"""Check a real OpenCode edit and audit its disposable session, including a running test.

    python3 bench/check_opencode.py
    python3 bench/check_opencode.py --model /path/to/local/MLX/snapshot

A loopback upstream requests a read, one edit and a fixed unittest command. The
optional local model supplies only the edit arguments, using the redacted line.
The test reads the file as text. It never imports or executes generated code.
No existing client profiles, model APIs or session databases are used.
"""
from __future__ import annotations

import argparse
import http.server
import json
import os
import re
import sqlite3
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

import contributions as edits
from latency import Proxy
sys.path.insert(0, str(Path(__file__).resolve().parent / "manual"))
from local_edit_eval import EDIT, infer, load_model, parse_edit

CASE = edits.edit_cases()[0]
CHECK = """from pathlib import Path
import http.client
import unittest

class CheckPort(unittest.TestCase):
    def test_port(self):
        conn = http.client.HTTPConnection("127.0.0.1", {port}, timeout=15)
        conn.request("GET", "/running")
        self.assertEqual(conn.getresponse().status, 200)
        conn.close()
        self.assertIn(":6544/app", Path("config/settings.py").read_text())
"""


def audit(server, running: bool) -> dict:
    db = server.root / "data/opencode/opencode.db"
    if not db.is_file() or not db.resolve().is_relative_to(server.root):
        raise RuntimeError("missing temporary OpenCode database")
    with sqlite3.connect(db.as_uri() + "?mode=ro", uri=True) as sql:
        [(sid,)] = sql.execute("SELECT DISTINCT session_id FROM session_message").fetchall()
        split = sql.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='session_part'").fetchone()
        parts = sql.execute("SELECT count(*) FROM session_part WHERE session_id=?", (sid,)).fetchone()[0] if split else 0
    result = subprocess.run([server.binary, "audit", "--repo", str(server.repo), "--session", f"{db}#{sid}", "--json"],
                            cwd=server.repo, env=server.env, capture_output=True, check=True, timeout=10)
    report = json.loads(result.stdout)
    timeline = [s for turn in report["turns"] for s in turn["timeline"]]
    checks = [(s["kind"], s["failed"]) for s in timeline]
    expected = [("edit", False)] if running else [("edit", False), ("test", False)]
    if report["evidence"]["status"] != "complete" or report["metrics"]["total_tool_calls"] != 3 or checks != expected:
        raise RuntimeError("audit did not recover the tool calls and test status")
    if bool(report["alerts"]) != running:
        raise RuntimeError("an edit must remain unchecked until the test finishes")
    return {"part_rows": parts, "tools": 3, "passed_tests": int(not running)}


def edit_call(messages, model):
    content = messages[-1]["content"]
    match = re.search(r'DATABASE_URL = "postgres://[^"\n]+"', content)
    if not match or not edits.PLACEHOLDER.search(match[0]) or ":6543/app" not in match[0]:
        raise ValueError("missing redacted line or port")
    line = match[0]
    if model is None:
        return {"path": CASE["path"], "oldString": line, "newString": line.replace(":6543/", ":6544/")}
    task = next(m["content"] for m in messages if m["role"] == "user")
    prompt = [messages[0], {"role": "user", "content": f"{task}\n{EDIT}\n{CASE['path']}:\n{line}"}]
    answer, _ = infer(*model, prompt)
    call = parse_edit(answer)
    if not call or call.get("file_path") != CASE["path"] or call.get("old_string") != line:
        raise ValueError("local model did not identify the redacted file and line")
    return {"path": CASE["path"], "oldString": line, "newString": call["new_string"]}


class Upstream(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path != "/running":
            self.send_error(404)
            return
        self.server.running = audit(self.server, running=True)
        self.send_response(200)
        self.end_headers()

    def do_POST(self):
        server = self.server
        if self.path != edits.PROTOCOLS["chat"]:
            self.send_error(404)
            return
        req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if any(s in json.dumps(req) for s in CASE["secrets"]):
            server.leaked = True
            self.send_error(400)
            return
        tool, args = "", None
        if req.get("tools"):
            server.steps += 1
            if server.steps == 1:
                tool, args = "read", {"path": CASE["path"]}
            elif server.steps == 2:
                tool, args = "edit", edit_call(req["messages"], server.model)
            elif server.steps == 3:
                tool, args = "shell", {"command": "python3 -m unittest -q test_config", "description": "Check the port"}
        raw = edits.reply_stream("chat", "" if args else "Done.", args, tool_name=tool, call_id=f"call_{server.steps}")
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)


def check(root: Path, binary: Path, model):
    repo = root / "repo"
    path = repo / CASE["path"]
    path.parent.mkdir(parents=True)
    path.write_text(CASE["content"])
    env = {"HOME": str(root / "client"), "PATH": os.environ["PATH"], "PWD": str(repo), "TMPDIR": str(root),
           "XDG_CONFIG_HOME": str(root / "conf"), "XDG_DATA_HOME": str(root / "data"),
           "XDG_CACHE_HOME": str(root / "cache"), "XDG_STATE_HOME": str(root / "client-state"),
           "OPENCODE_DISABLE_MODELS_FETCH": "1", "DEEPSEEK_API_KEY": "fixture-local", "LANG": "en_US.UTF-8"}
    Path(env["HOME"]).mkdir()
    with http.server.HTTPServer(("127.0.0.1", 0), Upstream) as server:
        server.root, server.repo, server.binary, server.env = root, repo, binary, env
        server.steps, server.running, server.leaked, server.model = 0, None, False, model
        (repo / "test_config.py").write_text(CHECK.format(port=server.server_port))
        for cmd in (["init", "-q"], ["add", "."],
                    ["-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "start"]):
            subprocess.run(["git", *cmd], cwd=repo, env=env, check=True)
        proxy = Proxy(str(binary), server.server_port, root)
        student = Path(os.environ.get("HOLDBACK_STUDENT_DIR", Path.home() / ".cache/holdback/holdback-student"))
        proxy.env.update(HOLDBACK_DETECTOR="distilled", HOLDBACK_STUDENT_DIR=str(student.resolve()))
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            proxy.start()
            base = f"http://127.0.0.1:{proxy.port}/stub/v1"
            config = root / "conf/opencode/opencode.json"
            config.parent.mkdir(parents=True)
            config.write_text(json.dumps({"providers": {"deepseek": {"settings": {"baseURL": base}}}}))
            proc = subprocess.run(["opencode", "run", "--standalone", "--auto", "-m", "deepseek/deepseek-flash", CASE["task"]],
                                  cwd=repo, env=env, capture_output=True, stdin=subprocess.DEVNULL, timeout=120, check=False)
            if proc.returncode or server.leaked or server.steps != 4 or path.read_text() != CASE["expected"] or not server.running:
                raise RuntimeError(f"OpenCode failed (exit {proc.returncode}, requests {server.steps}, leak {server.leaked})")
            final = audit(server, running=False)
            print(f"PASS  OpenCode exact edit, no exposure. During test {server.running}. After test {final}.")
        finally:
            proxy.stop()
            server.shutdown()
            thread.join()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--model", type=Path)
    parser.add_argument("--bin", type=Path, default=Path(edits.spanlib.BINARY))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="hb-opencode-") as work:
        check(Path(work).resolve(), args.bin.resolve(), load_model(args.model) if args.model else None)
