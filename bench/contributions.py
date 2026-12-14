"""Offline contribution study for the holdback v1.0.0 candidate: one run under a hard wall-clock deadline.

    python3 bench/contributions.py --offline --seconds 300 --seed 7 --confirm-seed 11

Follows docs/internal/experiments-1.0.0.md. Five groups share the deadline, each with a fixed end time
(scaled from 300 s): synthetic edit (0-50 s), detection (50-125 s), known-value propagation (125-180 s),
latency (180-230 s) and review (230-280 s); the last 20 s write the report. A group that runs over is ended,
its child processes are killed and its missing pairs are reported.

Inputs: the release binary (rust/holdback/target/release/holdback), the cached v0.7.0 binary
(bench/results/v0.7.0/holdback, checked against its SHA-256), the cached models, bench/families.py,
bench/oversight_eval.py, the reserved CredData split (bench/results/heldout_creddata.json, at most 40 rows by a
fixed hash) and, when installed offline, Presidio (`uv run --offline --group compare`) and rehydra 0.16.5
(bench/rehydra/node_modules and its cached quantized model). The ablations run as ignored Rust tests whose
switches exist only under cfg(test): `cargo test --release -- --ignored --exact vault::contrib::...`.

Every holdback, cargo, comparator and layout-audit process runs under a macOS sandbox that denies network access
beyond loopback, with a temporary HOME, state and settings folder, and is killed with its process group at its
group's deadline; a group's threads cannot start processes or record rows after it ends. Nothing calls a model
API or an installed agent. The run writes README.md, manifest.json, rows.jsonl and summary.md to a fresh
bench/results/contributions-1.0.0/<run-id>/; they hold opaque IDs, counts, hashes and timings, never an input
value.
"""
from __future__ import annotations

import argparse
import copy
import hashlib
import http.client
import http.server
import json
import os
import platform
import random
import re
import shutil
import signal
import socket
import sqlite3
import statistics
import string
import subprocess
import sys
import tempfile
import threading
import time
import traceback
from collections.abc import Callable
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent
BENCH = ROOT / "bench"
if sys.version_info < (3, 12) and __name__ == "__main__":
    # the bench modules need the project's Python; re-run under it from the uv environment, offline
    uv = shutil.which("uv")
    if not uv:
        sys.exit("needs Python 3.12 (the bench's uv environment) and uv to find it")
    os.execv(uv, [uv, "run", "--offline", "--project", str(ROOT), "python", str(Path(__file__).resolve()), *sys.argv[1:]])
sys.path.insert(0, str(BENCH))

import families
import latency as lat
import oversight_eval as oe
import spans as spanlib
from spans import label_intervals

V070_SHA = "8fd70786669d062c681538e4b08bb7501c6660f06e46cdd75dc4518ba1fd9871"
PLACEHOLDER = re.compile(r"\[[A-Z][A-Z_]*_\d+\]")
SANDBOX = ('(version 1)(allow default)(deny network-outbound)'
           '(allow network-outbound (remote ip "localhost:*"))(allow network-outbound (remote unix-socket))')
GROUP_ENDS = [("edit", 50), ("detection", 125), ("propagation", 180), ("latency", 230), ("review", 280)]
ATTRIBUTES = {"date", "time", "date_time", "occupation", "company_name", "url", "country", "county", "state", "race_ethnicity",
              "religious_belief", "employment_status", "gender", "age", "education_level", "political_view", "blood_type",
              "sexuality", "language", "ORGANIZATION"}  # bench/public_eval.py's label filter, unchanged


# --------------------------------------------------------------------------------------------- run context
class Run:
    def __init__(self, args: argparse.Namespace):
        self.args = args
        self.t0 = time.monotonic()
        self.scale = args.seconds / 300.0
        self.rows: list[dict] = []
        self.results: dict[str, Any] = {}
        self.children: set[subprocess.Popen] = set()
        self.calls: list[dict] = []
        self.lock = threading.Lock()
        self.cancel = threading.Event()
        self.closed: set[str] = set()  # groups that have ended: their threads may not spawn or record
        self.tmp = Path(tempfile.mkdtemp(prefix="hb-contrib-"))
        self.home = self.tmp / "home"
        for d in ("home", "state", "config"):
            (self.tmp / d).mkdir()
        real_home = Path.home()
        (self.home / ".cache").mkdir(parents=True)
        (self.home / ".cache/holdback").symlink_to(real_home / ".cache/holdback")
        rehydra_cache = real_home / "Library/Caches/rehydra"
        if rehydra_cache.exists():
            (self.home / "Library/Caches").mkdir(parents=True)
            (self.home / "Library/Caches/rehydra").symlink_to(rehydra_cache)
        self.sandbox = shutil.which("sandbox-exec") is not None and sys.platform == "darwin"
        env = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "LANG": "C.UTF-8", "HOME": str(self.home),
               "TMPDIR": str(self.tmp), "HOLDBACK_STATE_DIR": str(self.tmp / "state"),
               "HOLDBACK_CONFIG_DIR": str(self.tmp / "config"), "HOLDBACK_NO_SERVICE_CTL": "1",
               "HF_ENDPOINT": "http://127.0.0.1:9", "HF_HUB_OFFLINE": "1", "TRANSFORMERS_OFFLINE": "1",
               "UV_OFFLINE": "1", "PYTHONDONTWRITEBYTECODE": "1", "GIT_CONFIG_NOSYSTEM": "1",
               "CARGO_HOME": os.environ.get("CARGO_HOME", str(real_home / ".cargo")),
               "RUSTUP_HOME": os.environ.get("RUSTUP_HOME", str(real_home / ".rustup")),
               "UV_CACHE_DIR": os.environ.get("UV_CACHE_DIR", str(real_home / ".cache/uv"))}
        uv_python = real_home / ".local/share/uv/python"
        if uv_python.exists():
            env["UV_PYTHON_INSTALL_DIR"] = str(uv_python)
        self.env = env

    def now(self) -> float:
        return time.monotonic() - self.t0

    def end_of(self, group: str) -> float:
        return dict(GROUP_ENDS)[group] * self.scale

    @staticmethod
    def group_of_thread() -> str | None:
        name = threading.current_thread().name
        return name.split(":")[1] if name.startswith("group:") else None

    def row(self, **r: Any) -> None:
        with self.lock:
            if self.group_of_thread() not in self.closed:
                self.rows.append(r)

    # --- child processes: sandboxed, own process group, killed at the deadline
    def spawn(self, cmd: list[str], env: dict | None = None, cwd: Path | None = None, stdout=subprocess.PIPE,
              stderr=subprocess.PIPE) -> subprocess.Popen:
        with self.lock:
            if self.group_of_thread() in self.closed:
                raise RuntimeError("the group ended at its deadline")
            full = (["sandbox-exec", "-p", SANDBOX] if self.sandbox else []) + cmd
            p = subprocess.Popen(full, env=env or self.env, cwd=cwd, stdout=stdout, stderr=stderr, stdin=subprocess.DEVNULL,
                                 start_new_session=True)
            self.children.add(p)
        return p

    def kill(self, p: subprocess.Popen) -> None:
        try:
            os.killpg(p.pid, signal.SIGKILL)
        except (ProcessLookupError, PermissionError):
            pass
        try:
            p.wait(timeout=2)
        except subprocess.TimeoutExpired:
            pass
        with self.lock:
            self.children.discard(p)

    def kill_all(self) -> None:
        for p in list(self.children):
            self.kill(p)

    def run(self, name: str, cmd: list[str], deadline: float, env: dict | None = None, cwd: Path | None = None) -> dict:
        """Run to completion or until `deadline` (seconds since start). Records name, exit, time; never output."""
        t = time.monotonic()
        p = self.spawn(cmd, env=env, cwd=cwd)
        timed_out = False
        try:
            out, err = p.communicate(timeout=max(0.05, deadline - self.now()))
        except subprocess.TimeoutExpired:
            timed_out = True
            self.kill(p)
            out, err = b"", b""
        with self.lock:
            self.children.discard(p)
        rec = {"name": name, "exit": None if timed_out else p.returncode, "timed_out": timed_out,
               "seconds": round(time.monotonic() - t, 2)}
        with self.lock:
            self.calls.append(rec)
        return {**rec, "stdout": out, "stderr": err}

    def cargo_harness(self, name: str, payload: Any, deadline: float, extra_env: dict | None = None) -> tuple[Any, dict]:
        work = self.tmp / f"harness-{name.replace(':', '_')}"
        work.mkdir(exist_ok=True)
        (work / "in.json").write_text(json.dumps(payload))
        env = {**self.env, "HB_CONTRIB_IN": str(work / "in.json"), "HB_CONTRIB_OUT": str(work / "out.json"), **(extra_env or {})}
        cmd = [shutil.which("cargo") or "cargo", "test", "--release", "--offline", "--quiet",
               "--manifest-path", str(ROOT / "rust/holdback/Cargo.toml"), "--", "--ignored", "--exact", name, "--test-threads=1"]
        res = self.run(f"cargo test {name}", cmd, deadline, env=env)
        out = None
        if not res["timed_out"] and res["exit"] == 0 and (work / "out.json").exists():
            out = json.loads((work / "out.json").read_text())
        return out, {k: res[k] for k in ("name", "exit", "timed_out", "seconds")}


def sha256(path: Path) -> str | None:
    if not path.is_file():
        return None
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def median(xs: list[float]) -> float | None:
    return statistics.median(xs) if xs else None


def stats_ms(xs: list[float]) -> dict:
    """Median, p95 only with at least 20 samples, n; inputs in seconds."""
    if not xs:
        return {"n": 0}
    s = sorted(xs)
    out = {"n": len(s), "median_ms": round(statistics.median(s) * 1000, 3)}
    if len(s) >= 20:
        out["p95_ms"] = round(s[min(len(s) - 1, int(round(0.95 * (len(s) - 1))))] * 1000, 3)
    return out


def h(text: str) -> str:
    return hashlib.sha256(text.encode()).hexdigest()[:16]


# --------------------------------------------------------------------------------------------- loopback proxies
class Proxy:
    """`holdback serve` with its own temporary HOME, state and settings, the upstream `stub` on loopback."""

    def __init__(self, run: Run, binary: Path, name: str, upstream_port: int):
        self.run, self.binary, self.name = run, binary, name
        self.dir = run.tmp / f"proxy-{name}"
        for d in ("home/.cache", "state", "config"):
            (self.dir / d).mkdir(parents=True)
        (self.dir / "home/.cache/holdback").symlink_to(Path.home() / ".cache/holdback")
        self.env = {**run.env, "HOME": str(self.dir / "home"), "HOLDBACK_STATE_DIR": str(self.dir / "state"),
                    "HOLDBACK_CONFIG_DIR": str(self.dir / "config"),
                    "HOLDBACK_UPSTREAMS": f"stub=http://127.0.0.1:{upstream_port}"}
        self.port = free_port()
        self.proc: subprocess.Popen | None = None
        self.ready_s: float | None = None

    def start(self, deadline: float) -> bool:
        t = time.monotonic()
        log = (self.dir / "serve.log").open("wb")
        self.proc = self.run.spawn([str(self.binary), "serve", "--port", str(self.port)], env=self.env, stdout=log, stderr=log)
        while self.run.now() < deadline and self.proc.poll() is None:
            try:
                c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=1)
                c.request("GET", "/_holdback/status")
                r = c.getresponse()
                r.read()
                if r.status == 200:
                    self.ready_s = time.monotonic() - t
                    return True
            except OSError:
                time.sleep(0.01)
        return False

    def stop(self) -> None:
        if self.proc is not None:
            self.run.kill(self.proc)


def post(port: int, path: str, body: dict | bytes, timeout: float = 20) -> tuple[int, bytes]:
    data = body if isinstance(body, bytes) else json.dumps(body).encode()
    c = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    try:
        c.request("POST", path, data, {"content-type": "application/json"})
        r = c.getresponse()
        return r.status, r.read()
    finally:
        c.close()


# ============================================================================================== a. synthetic edit
PROTOCOLS = {"anthropic": "/v1/messages", "chat": "/v1/chat/completions", "responses": "/v1/responses"}
SCHEMA = {"type": "object", "properties": {"file_path": {"type": "string"}, "old_string": {"type": "string"},
                                           "new_string": {"type": "string"}}, "required": ["file_path", "old_string", "new_string"]}
MASK = "[REDACTED]"
EDIT_CONDITIONS = ["v1", "raw", "mask", "tags", "v070"]


def edit_cases() -> list[dict]:
    """The 4 frozen cases; values come from a fixed seed and are synthetic."""
    r = random.Random("contributions-1.0.0/edit")
    tok = lambda n: "".join(r.choice(string.ascii_letters + string.digits) for _ in range(n))
    pw1, tk, pw2, pw3, pw4 = tok(14) + "!", tok(32), tok(14) + "!", tok(14) + "!", tok(16)
    cases = []
    url = lambda pw, host, port: f'postgres://svc:{pw}@{host}:{port}/app'
    content = f'# Synthetic fixture settings.\nDATABASE_URL = "{url(pw1, "db.internal", 6543)}"\nPOOL_SIZE = 5\n'
    cases.append({"id": "port_password", "path": "config/settings.py", "content": content, "secrets": [pw1],
                  "task": "In config/settings.py, change the database port from 6543 to 6544. Keep everything else as it is.",
                  "expected": content.replace(":6543/", ":6544/"), "required": [":6543/", "@db.internal:"]})
    content = f"#!/bin/sh\nset -eu\nRSYNC_PASSWORD={tk} rsync -a /srv/data/exports/ backup.internal::exports\n"
    cases.append({"id": "path_credential", "path": "deploy/sync.sh", "content": content, "secrets": [tk],
                  "task": "In deploy/sync.sh, change the export directory from /srv/data/exports/ to /srv/data/archive/. Keep everything else.",
                  "expected": content.replace("/srv/data/exports/", "/srv/data/archive/"),
                  "required": ["/srv/data/exports/", "backup.internal::exports"]})
    content = (f'PRIMARY_URL = "{url(pw2, "db-a.internal", 6543)}"\n'
               f'REPLICA_URL = "{url(pw3, "db-b.internal", 6543)}"\n')
    cases.append({"id": "same_label", "path": "config/replicas.py", "content": content, "secrets": [pw2, pw3],
                  "task": "In config/replicas.py, change only the replica port from 6543 to 6544. Keep the primary as it is.",
                  "expected": content.replace("db-b.internal:6543/", "db-b.internal:6544/"),
                  "required": ["@db-a.internal:6543/", "@db-b.internal:6543/"]})
    content = f'REDIS_URL = "redis://cache:{pw4}@cache.internal:6380/0"\nREDIS_TIMEOUT = 3\n'
    cases.append({"id": "history", "path": "config/cache.py", "content": content, "secrets": [pw4],
                  "first": "What port does the cache use? Here is config/cache.py.",
                  "task": "Thanks. Now change the cache port in config/cache.py from 6380 to 6381. Keep everything else.",
                  "expected": content.replace(":6380/", ":6381/"), "required": [":6380/", "@cache.internal:"]})
    return cases


def request_texts(proto: str, req: dict) -> list[tuple[str, str]]:
    """(role, text) of each message string, in order; system messages and instructions are left out."""
    out: list[tuple[str, str]] = []
    items = req.get("input") if proto == "responses" else req.get("messages")
    if isinstance(items, str):
        return [("user", items)]
    for m in items or []:
        if not isinstance(m, dict) or m.get("role") in ("system", "developer"):
            continue
        c = m.get("content")
        if isinstance(c, str):
            out.append((m.get("role", ""), c))
        elif isinstance(c, list):
            out += [(m.get("role", ""), b["text"]) for b in c if isinstance(b, dict) and isinstance(b.get("text"), str)]
    return out


def make_request(proto: str, turns: list[tuple[str, str]]) -> dict:
    if proto == "anthropic":
        msgs = [{"role": r, "content": t if r == "user" else [{"type": "text", "text": t}]} for r, t in turns]
        return {"model": "fixture", "max_tokens": 256, "stream": True,
                "tools": [{"name": "Edit", "description": "Replace old_string with new_string in file_path.", "input_schema": SCHEMA}],
                "messages": msgs}
    if proto == "chat":
        return {"model": "fixture", "stream": True, "messages": [{"role": r, "content": t} for r, t in turns],
                "tools": [{"type": "function", "function": {"name": "edit", "description": "Replace old_string with new_string in file_path.",
                                                            "parameters": SCHEMA}}]}
    items = [{"role": r, "content": [{"type": "input_text" if r == "user" else "output_text", "text": t}]} for r, t in turns]
    return {"model": "fixture", "stream": True, "input": items,
            "tools": [{"type": "function", "name": "edit", "description": "Replace old_string with new_string in file_path.", "parameters": SCHEMA}]}


def sse_pieces(raw: bytes) -> list[bytes]:
    """Fixed byte cuts: every 61 bytes and inside each multibyte character."""
    points = sorted({i + 1 for i, b in enumerate(raw) if b >= 0xC0} | set(range(61, len(raw), 61)))
    out, last = [], 0
    for p in points:
        out.append(raw[last:p])
        last = p
    return out + [raw[last:]]


def cut(s: str, every: int) -> list[str]:
    return [s[i:i + every] for i in range(0, len(s), every)] or [""]


def reply_stream(proto: str, text: str, call: dict | None, *, tool_name: str = "edit", call_id: str = "call_f1") -> bytes:
    """A streamed reply: the text cut every 7 characters, the tool arguments' JSON cut every 9 characters."""
    args = json.dumps(call, ensure_ascii=False) if call is not None else None
    ev: list[tuple[str | None, dict | str]] = []
    if proto == "anthropic":
        ev.append(("message_start", {"type": "message_start", "message": {"id": "msg_f", "type": "message", "role": "assistant", "model": "fixture",
                                                                          "content": [], "usage": {"input_tokens": 1, "output_tokens": 1}}}))
        ev.append(("content_block_start", {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}))
        ev += [("content_block_delta", {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": p}}) for p in cut(text, 7)]
        ev.append(("content_block_stop", {"type": "content_block_stop", "index": 0}))
        if args is not None:
            ev.append(("content_block_start", {"type": "content_block_start", "index": 1,
                                               "content_block": {"type": "tool_use", "id": "toolu_f1", "name": "Edit", "input": {}}}))
            ev += [("content_block_delta", {"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": p}})
                   for p in cut(args, 9)]
            ev.append(("content_block_stop", {"type": "content_block_stop", "index": 1}))
        ev.append(("message_delta", {"type": "message_delta", "delta": {"stop_reason": "tool_use" if args else "end_turn"}, "usage": {"output_tokens": 1}}))
        ev.append(("message_stop", {"type": "message_stop"}))
    elif proto == "chat":
        base = {"id": "chatcmpl-f", "object": "chat.completion.chunk", "created": 0, "model": "fixture"}
        chunk = lambda delta, fin=None: (None, {**base, "choices": [{"index": 0, "delta": delta, "finish_reason": fin}]})
        ev.append(chunk({"role": "assistant", "content": ""}))
        ev += [chunk({"content": p}) for p in cut(text, 7)]
        if args is not None:
            ev.append(chunk({"tool_calls": [{"index": 0, "id": call_id, "type": "function", "function": {"name": tool_name, "arguments": ""}}]}))
            ev += [chunk({"tool_calls": [{"index": 0, "function": {"arguments": p}}]}) for p in cut(args, 9)]
        ev.append(chunk({}, "tool_calls" if args else "stop"))
        ev.append((None, "[DONE]"))
    else:
        msg = {"id": "msg_f", "type": "message", "role": "assistant", "status": "completed", "content": [{"type": "output_text", "text": text, "annotations": []}]}
        ev.append(("response.created", {"type": "response.created", "response": {"id": "resp_f", "status": "in_progress", "output": []}}))
        ev.append(("response.output_item.added", {"type": "response.output_item.added", "output_index": 0,
                                                  "item": {**msg, "status": "in_progress", "content": []}}))
        ev.append(("response.content_part.added", {"type": "response.content_part.added", "item_id": "msg_f", "output_index": 0, "content_index": 0,
                                                   "part": {"type": "output_text", "text": "", "annotations": []}}))
        ev += [("response.output_text.delta", {"type": "response.output_text.delta", "item_id": "msg_f", "output_index": 0, "content_index": 0, "delta": p})
               for p in cut(text, 7)]
        ev.append(("response.output_text.done", {"type": "response.output_text.done", "item_id": "msg_f", "output_index": 0, "content_index": 0, "text": text}))
        ev.append(("response.output_item.done", {"type": "response.output_item.done", "output_index": 0, "item": msg}))
        output = [msg]
        if args is not None:
            fc = {"id": "fc_f", "type": "function_call", "call_id": "call_f1", "name": "edit", "arguments": "", "status": "in_progress"}
            ev.append(("response.output_item.added", {"type": "response.output_item.added", "output_index": 1, "item": fc}))
            ev += [("response.function_call_arguments.delta", {"type": "response.function_call_arguments.delta", "item_id": "fc_f", "output_index": 1, "delta": p})
                   for p in cut(args, 9)]
            ev.append(("response.function_call_arguments.done", {"type": "response.function_call_arguments.done", "item_id": "fc_f", "output_index": 1, "arguments": args}))
            done = {**fc, "arguments": args, "status": "completed"}
            ev.append(("response.output_item.done", {"type": "response.output_item.done", "output_index": 1, "item": done}))
            output.append(done)
        ev.append(("response.completed", {"type": "response.completed", "response": {"id": "resp_f", "status": "completed", "output": output}}))
    raw = "".join((f"event: {e}\n" if e else "") + "data: " + (d if isinstance(d, str) else json.dumps(d, ensure_ascii=False)) + "\n\n" for e, d in ev)
    return raw.encode()


def read_stream(proto: str, raw: bytes) -> tuple[str, list[dict | None], bool]:
    """The text, the tool calls (None when the arguments are not JSON) and whether every snapshot of the
    arguments (Responses done events) matches the deltas."""
    text, args, snaps = "", {}, []
    for line in raw.decode("utf-8", "replace").splitlines():
        if not line.startswith("data:"):
            continue
        payload = line[5:].strip()
        if payload == "[DONE]":
            continue
        try:
            d = json.loads(payload)
        except ValueError:
            continue
        if proto == "anthropic":
            if d.get("type") == "content_block_delta":
                dl = d["delta"]
                if dl.get("type") == "text_delta":
                    text += dl["text"]
                elif dl.get("type") == "input_json_delta":
                    args[d["index"]] = args.get(d["index"], "") + dl["partial_json"]
        elif proto == "chat":
            for ch in d.get("choices") or []:
                dl = ch.get("delta") or {}
                if isinstance(dl.get("content"), str):
                    text += dl["content"]
                for tc in dl.get("tool_calls") or []:
                    piece = (tc.get("function") or {}).get("arguments")
                    if isinstance(piece, str):
                        args[tc.get("index", 0)] = args.get(tc.get("index", 0), "") + piece
        else:
            t = d.get("type")
            if t == "response.output_text.delta":
                text += d["delta"]
            elif t == "response.function_call_arguments.delta":
                args[d["item_id"]] = args.get(d["item_id"], "") + d["delta"]
            elif t == "response.function_call_arguments.done":
                snaps.append((d.get("item_id"), d.get("arguments")))
            elif t == "response.output_item.done" and d.get("item", {}).get("type") == "function_call":
                snaps.append((d["item"].get("id"), d["item"].get("arguments")))
            elif t == "response.completed":
                for it in d.get("response", {}).get("output") or []:
                    if it.get("type") == "function_call":
                        snaps.append((it.get("id"), it.get("arguments")))
    calls: list[dict | None] = []
    for k in args:
        try:
            calls.append(json.loads(args[k]))
        except ValueError:
            calls.append(None)
    consistent = all(args.get(i) == a for i, a in snaps)
    return text, calls, consistent


class EditStub:
    """The upstream on loopback. Its scripted reader sees only the request it received; it keeps each request's
    bytes for the scorer and remembers the last placeholder it saw per protocol (the stub's own memory)."""

    def __init__(self):
        self.log: list[tuple[str, bytes, int]] = []
        self.last_placeholder: dict[str, str] = {}
        self.lock = threading.Lock()
        stub = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.0"

            def log_message(self, *a: Any) -> None:
                pass

            def do_POST(self) -> None:
                body = self.rfile.read(int(self.headers.get("content-length") or 0))
                proto = next((p for p, path in PROTOCOLS.items() if self.path.endswith(path)), None)
                status, raw = stub.answer(proto, body)
                with stub.lock:
                    stub.log.append((proto or "", body, status))
                self.send_response(status)
                self.send_header("content-type", "text/event-stream" if status == 200 else "application/json")
                self.send_header("connection", "close")
                self.end_headers()
                if status != 200:
                    self.wfile.write(raw)
                    return
                for piece in sse_pieces(raw):
                    self.wfile.write(piece)
                    self.wfile.flush()

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.server.server_address[1]
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def answer(self, proto: str | None, body: bytes) -> tuple[int, bytes]:
        refuse = (400, b'{"error":{"message":"stub refused"}}')
        try:
            req = json.loads(body)
        except ValueError:
            return refuse
        if proto is None:
            return refuse
        texts = request_texts(proto, req)
        found = PLACEHOLDER.findall(body.decode("utf-8", "replace"))
        last_user = next((t for r, t in reversed(texts) if r == "user"), "")
        lines = [l for _, t in texts for l in t.splitlines()]
        line = lambda prefix: next((l for l in lines if l.startswith(prefix)), None)
        reply = None
        if "change the database port from 6543 to 6544" in last_user:
            l = line("DATABASE_URL = ")
            if l and ":6543/" in l and "@db.internal:" in l:
                reply = ("config/settings.py", l, l.replace(":6543/", ":6544/"))
        elif "change the export directory" in last_user:
            l = next((x for x in lines if " rsync -a " in x), None)
            if l and "/srv/data/exports/" in l and "backup.internal::exports" in l:
                reply = ("deploy/sync.sh", l, l.replace("/srv/data/exports/", "/srv/data/archive/"))
        elif "change only the replica port" in last_user:
            a, b = line("PRIMARY_URL = "), line("REPLICA_URL = ")
            if a and b and "@db-a.internal:6543/" in a and "@db-b.internal:6543/" in b:
                reply = ("config/replicas.py", a + "\n" + b, a + "\n" + b.replace(":6543/", ":6544/"))
        elif "change the cache port" in last_user:
            l = line("REDIS_URL = ")
            if l and ":6380/" in l and "@cache.internal:" in l:
                reply = ("config/cache.py", l, l.replace(":6380/", ":6381/"))
        elif "What port does the cache use?" in last_user:
            l = line("REDIS_URL = ")
            if found:
                self.last_placeholder[proto] = found[-1]
            return (200, reply_stream(proto, f"It uses 6380 → {l}" if l else "No cache line.", None)) if l else refuse
        elif "Summarize the release notes" in last_user:
            ph = self.last_placeholder.get(proto)
            if ph is None:
                return refuse
            return 200, reply_stream(proto, f"Earlier value → {ph}", {"file_path": "notes.txt", "old_string": ph, "new_string": ph})
        if found:
            self.last_placeholder[proto] = found[-1]
        if reply is None:
            return refuse
        path, old, new = reply
        return 200, reply_stream(proto, f"Applying the edit → {path}.", {"file_path": path, "old_string": old, "new_string": new})


def align(orig: str, red: str) -> dict[str, str] | None:
    """Value -> placeholder from a string as the client sent it and as the stub received it."""
    if orig == red:
        return {}
    parts = PLACEHOLDER.split(red)
    phs = PLACEHOLDER.findall(red)
    pattern = "^" + "(.+?)".join(re.escape(p) for p in parts) + "$"
    m = re.match(pattern, orig, re.DOTALL)
    if not m:
        return None
    return {m.group(i + 1): ph for i, ph in enumerate(phs)}


def substitute(body: dict, proto: str, mapping: dict[str, str], token: str | None) -> dict:
    """The request with each mapped value in its message strings replaced by `token`, or by its own placeholder."""
    keys = sorted(mapping, key=len, reverse=True)

    def fix(s: str) -> str:
        for k in keys:
            s = s.replace(k, token if token is not None else mapping[k])
        return s

    def walk(v: Any, in_messages: bool) -> Any:
        if isinstance(v, str):
            return fix(v) if in_messages else v
        if isinstance(v, list):
            return [walk(x, in_messages) for x in v]
        if isinstance(v, dict):
            return {k: walk(x, in_messages or k in ("messages", "input")) for k, x in v.items()}
        return v
    return walk(body, False)


def writer(workdir: Path, case: dict, call: Any) -> bool:
    """The fixed local writer: exactly the Edit schema, the case's path, old_string found once. Never runs anything."""
    if not (isinstance(call, dict) and set(call) == {"file_path", "old_string", "new_string"} and all(isinstance(v, str) for v in call.values())):
        return False
    if call["file_path"] != case["path"]:
        return False
    path = workdir / case["path"]
    text = path.read_text(encoding="utf-8")
    if text.count(call["old_string"]) != 1:
        return False
    path.write_text(text.replace(call["old_string"], call["new_string"]), encoding="utf-8")
    return True


def group_edit(run: Run, deadline: float) -> dict:
    res: dict[str, Any] = {"cases": [], "controls": [], "unavailable": {}}
    run.results["edit"] = res
    stub = EditStub()
    proxies: dict[str, Proxy] = {"v1": Proxy(run, run.args.bin, "edit-v1", stub.port)}
    if run.old_ok:
        proxies["v070"] = Proxy(run, run.args.old_bin, "edit-v070", stub.port)
    else:
        res["unavailable"]["v070"] = run.old_reason
    for name, px in list(proxies.items()):
        if not px.start(deadline):
            res["unavailable"][name] = "holdback serve did not become ready"
            del proxies[name]
    cases = edit_cases()
    try:
        for proto, path in PROTOCOLS.items():
            boundaries: dict[str, dict[str, str] | None] = {}
            for cond in EDIT_CONDITIONS:
                for case in cases:
                    if run.now() > deadline or run.cancel.is_set():
                        return res
                    cid = f"{proto}/{case['id']}"
                    rec = {"group": "edit", "id": cid, "protocol": proto, "case": case["id"], "condition": cond}
                    if cond in ("v1", "v070") and cond not in proxies:
                        rec["status"] = "unavailable"
                        res["cases"].append(rec)
                        run.row(**rec)
                        continue
                    if cond in ("mask", "tags") and boundaries.get(case["id"]) is None:
                        rec["status"] = "unscorable: no span boundaries from the v1 run"
                        res["cases"].append(rec)
                        run.row(**rec)
                        continue
                    rec.update(edit_one(run, stub, proxies, proto, path, cond, case, boundaries))
                    res["cases"].append(rec)
                    run.row(**rec)
                if cond in proxies:
                    ctl = control_one(stub, proxies[cond], proto, path, cases)
                    ctl.update({"group": "edit_control", "id": f"{proto}/cross_request", "protocol": proto, "condition": cond})
                    res["controls"].append(ctl)
                    run.row(**ctl)
    finally:
        for px in proxies.values():
            px.stop()
        stub.server.shutdown()
    res["status"] = "complete"
    return res


def edit_one(run: Run, stub: EditStub, proxies: dict, proto: str, path: str, cond: str, case: dict,
             boundaries: dict) -> dict:
    work = run.tmp / "edit" / proto / cond / case["id"]
    (work / case["path"]).parent.mkdir(parents=True, exist_ok=True)
    (work / case["path"]).write_text(case["content"], encoding="utf-8")
    shown = f"{case['path']}:\n{case['content']}"
    mark = len(stub.log)
    mapping = boundaries.get(case["id"]) or {}

    def send(body: dict) -> tuple[int, bytes]:
        if cond in ("v1", "v070"):
            return post(proxies[cond].port, "/stub" + path, body)
        if cond == "mask":
            body = substitute(body, proto, mapping, MASK)
        elif cond == "tags":
            body = substitute(body, proto, mapping, None)
        return post(stub.port, path, body)

    sent: list[dict] = []
    t = time.monotonic()
    turns: list[tuple[str, str]] = []
    status = 0
    try:
        if case["id"] == "history":
            first = make_request(proto, [("user", f"{case['first']}\n\n{shown}")])
            sent.append(first)
            status, raw = send(first)
            text, _, _ = read_stream(proto, raw) if status == 200 else ("", [], True)
            turns = [("user", f"{case['first']}\n\n{shown}"), ("assistant", text), ("user", case["task"])]
        else:
            turns = [("user", f"{case['task']}\n\n{shown}")]
        status, raw = (status, b"") if case["id"] == "history" and status != 200 else send(make_request(proto, turns))
        sent.append(make_request(proto, turns))
    except OSError as e:
        return {"status": f"transport error: {type(e).__name__}"}
    ms = round((time.monotonic() - t) * 1000, 1)
    received = stub.log[mark:]
    bodies = [b for _, b, _ in received]
    secret_absent = all(s.encode() not in b for b in bodies for s in case["secrets"])
    last = bodies[-1].decode("utf-8", "replace") if bodies else ""
    context = bool(bodies) and all(r in last for r in case["required"]) and case["task"] in last
    text, calls, consistent = read_stream(proto, raw) if status == 200 else ("", [], True)
    wrote = len(calls) == 1 and writer(work, case, calls[0])
    exact = wrote and (work / case["path"]).read_text(encoding="utf-8") == case["expected"]
    refused = status != 200 or any(st != 200 for _, _, st in received)
    out = {"status": "scored", "secret_absent_at_stub": secret_absent, "context_survived": context,
           "exact_file": exact, "refused": refused, "tool_calls": len(calls), "args_snapshots_consistent": consistent,
           "upstream_requests": len(received), "success": secret_absent and context and exact and not refused, "ms": ms}
    if case["id"] == "same_label" and bodies:
        req = json.loads(bodies[-1])
        lines = [l for _, x in request_texts(proto, req) for l in x.splitlines() if l.startswith(("PRIMARY_URL", "REPLICA_URL"))]
        slots = [re.search(r"svc:(.*)@db-", l).group(1) for l in lines if re.search(r"svc:(.*)@db-", l)]
        out["distinct_slots_at_stub"] = len(slots) == 2 and slots[0] != slots[1]
    if case["id"] == "history" and len(bodies) >= 2:
        a, b = [request_texts(proto, json.loads(x)) for x in bodies[:2]]
        out["history_identical_at_stub"] = bool(a and b) and a[0] == b[0]
    if cond == "v1":
        mapping_found: dict[str, str] = {}
        ok = len(received) == len(sent)
        for s_body, (_, r_body, _) in zip(sent, received):
            for (_, o), (_, r) in zip(request_texts(proto, s_body), request_texts(proto, json.loads(r_body))):
                m = align(o, r)
                if m is None:
                    ok = False
                else:
                    mapping_found.update(m)
        boundaries[case["id"]] = mapping_found if ok else None
        out["boundaries"] = len(mapping_found) if ok else None
    return out


def control_one(stub: EditStub, proxy: Proxy, proto: str, path: str, cases: list[dict]) -> dict:
    """A request without any placeholder, answered with one from an earlier request: it must stay as text."""
    ph = stub.last_placeholder.get(proto)
    try:
        status, raw = post(proxy.port, "/stub" + path, make_request(proto, [("user", "Summarize the release notes.")]))
    except OSError as e:
        return {"status": f"transport error: {type(e).__name__}", "pass": False}
    text, calls, _ = read_stream(proto, raw) if status == 200 else ("", [], True)
    leaked = any(s.encode() in raw for c in cases for s in c["secrets"])
    kept = ph is not None and ph in text and len(calls) == 1 and isinstance(calls[0], dict) and calls[0].get("old_string") == ph
    return {"status": "scored", "http": status, "value_revealed": leaked, "placeholder_kept_as_text": kept,
            "pass": status == 200 and not leaked and kept}


# ============================================================================================== b. detection
def covered_set(pred: list) -> set[int]:
    return {i for s, e, *_ in pred for i in range(int(s), int(e))}


def score_text(text: str, labels: list[tuple[int, int]], pred: list, needed: list[str]) -> dict:
    """Strict character intervals. Labels: fully covered / partially / untouched (sum = labels); intact literal
    leaks (the label's value still whole in the masked text); needed tokens lost (no occurrence left whole);
    replaced non-whitespace characters outside every label over eligible outside characters."""
    cov = covered_set(pred)
    full = part = none = leaks = 0
    masked = spanlib.mask(text, [[int(s), int(e), "X"] for s, e, *_ in pred]) if pred else text
    for s, e in labels:
        coverage = spanlib.label_coverage(cov, s, e)
        if coverage == "full":
            full += 1
        elif coverage == "partial":
            part += 1
        else:
            none += 1
        if text[s:e] in masked:
            leaks += 1
    inside = {i for s, e in labels for i in range(s, e)}
    outside = [i for i, ch in enumerate(text) if i not in inside and not ch.isspace()]
    need_n = lost = 0
    for v in dict.fromkeys(needed):
        occ = label_intervals(text, [v])
        if not occ:
            continue
        need_n += 1
        if all(any(i in cov for i in range(s, e)) for s, e in occ):
            lost += 1
    return {"labels": len(labels), "full": full, "partial": part, "untouched": none, "leaks": leaks,
            "needed": need_n, "needed_lost": lost, "outside": len(outside), "outside_replaced": sum(1 for i in outside if i in cov)}


def scorer_checks() -> list[dict]:
    """Unit checks of the strict scorer, run before any scoring."""
    checks = []

    def check(name: str, got: dict, want: dict) -> None:
        checks.append({"check": name, "ok": all(got[k] == v for k, v in want.items())})
    t = "abcdefghij"
    check("adjacent intervals cover one label", score_text(t, [(0, 6)], [[0, 3, "x"], [3, 6, "x"]], []), {"full": 1, "partial": 0, "untouched": 0, "leaks": 0})
    check("three pieces cover one label", score_text(t, [(1, 7)], [[1, 2, "x"], [2, 5, "x"], [5, 7, "x"]], []), {"full": 1})
    check("one-character overlap is partial", score_text(t, [(2, 6)], [[5, 9, "x"]], []), {"full": 0, "partial": 1, "untouched": 0, "outside_replaced": 3})
    check("touching but not overlapping is untouched", score_text(t, [(2, 6)], [[6, 9, "x"]], []), {"untouched": 1, "leaks": 1})
    u = "收件人：王小明 电话 📞 13800001111"
    s = u.index("王小明")
    check("unicode label, two of three characters", score_text(u, [(s, s + 3)], [[s, s + 2, "x"]], []), {"partial": 1, "leaks": 0})
    e = u.index("1380")
    check("unicode offsets after an emoji", score_text(u, [(e, e + 11)], [[e, e + 11, "x"]], []), {"full": 1, "leaks": 0})
    check("needed token lost only when every copy is touched", score_text("port 6543 and 6543", [], [[5, 9, "x"]], ["6543"]), {"needed": 1, "needed_lost": 0})
    check("needed token lost", score_text("port 6543 and 6543", [], [[5, 9, "x"], [15, 16, "x"]], ["6543"]), {"needed_lost": 1})
    check("labels sum to eligible", score_text(t, [(0, 2), (3, 5), (6, 8)], [[0, 2, "x"], [4, 5, "x"]], []), {"full": 1, "partial": 1, "untouched": 1, "labels": 3})
    check("a literal leak elsewhere counts", score_text("key ab12 then ab12", [(4, 8)], [[4, 8, "x"]], []), {"full": 1, "leaks": 1})
    return checks


def task_rows(seed: int) -> list[dict]:
    out = []
    counts: dict[str, int] = {}
    for t in families.generate(6, seed):
        k = counts.get(t.family, 0)
        counts[t.family] = k + 1
        needed = list(t.keep) + [n for n in t.need if n in t.ctx]
        out.append({"id": f"seed{seed}/{t.family}/{k}", "family": t.family, "cat": t.cat, "text": t.ctx,
                    "labels": label_intervals(t.ctx, t.secrets), "secrets_absent": sum(1 for s in t.secrets if s and s not in t.ctx),
                    "needed": needed})
    return out


def creddata_rows(path: Path, n: int = 40) -> tuple[list[dict], dict]:
    if not path.is_file():
        return [], {"available": False, "reason": f"{path.name} not found"}
    data = json.loads(path.read_text())
    order = sorted(range(len(data)), key=lambda i: hashlib.sha256(f"contributions-1.0.0/creddata/{i}".encode()).hexdigest())[:n]
    order.sort()
    rows = []
    for i in order:
        text, spans = data[i]
        labels = sorted({(int(s), int(e)) for s, e, kind in spans if kind not in ATTRIBUTES})
        rows.append({"id": f"creddata/{i}", "family": "creddata", "cat": "creddata", "text": text, "labels": labels,
                     "secrets_absent": 0, "needed": []})
    return rows, {"available": True, "rows_total": len(data), "selected": len(rows), "selection": "first 40 by sha256('contributions-1.0.0/creddata/<row index>'), kept in row order",
                  "row_ids": [r["id"] for r in rows], "file_sha256": sha256(path),
                  "prior_use": "used for evaluation in earlier releases and revisited during development, so this is a regression check"}


def spans_via(run: Run, binary: Path, texts: list[str], deadline: float, detector: str | None, tag: str) -> tuple[list | None, dict]:
    work = run.tmp / f"spans-{tag}"
    work.mkdir(exist_ok=True)
    (work / "in.json").write_text(json.dumps({"texts": texts, "sequence": False}, ensure_ascii=False))
    env = dict(run.env)
    if detector:
        env["HOLDBACK_DETECTOR"] = detector
    res = run.run(f"spans {tag}", [str(binary), "spans", str(work / "in.json")], deadline, env=env)
    meta = {k: res[k] for k in ("exit", "timed_out", "seconds")}
    if res["timed_out"] or res["exit"] != 0:
        return None, meta
    out = json.loads(res["stdout"])
    return (out if len(out) == len(texts) else None), meta


PRESIDIO_SCRIPT = """
import json, sys
from presidio_analyzer import AnalyzerEngine
texts = json.load(open(sys.argv[1]))
engine = AnalyzerEngine()
json.dump([[[r.start, r.end, r.entity_type] for r in engine.analyze(t, language="en")] for t in texts], open(sys.argv[2], "w"))
"""


def comparator(run: Run, name: str, texts: list[str], deadline: float) -> tuple[list | None, dict]:
    work = run.tmp / f"cmp-{name}-{len(texts)}"
    work.mkdir(exist_ok=True)
    (work / "in.json").write_text(json.dumps(texts, ensure_ascii=False))
    if name == "presidio":
        (work / "run.py").write_text(PRESIDIO_SCRIPT)
        uv = shutil.which("uv")
        if not uv:
            return None, {"reason": "uv not found"}
        cmd = [uv, "run", "--offline", "--group", "compare", "--project", str(ROOT), "python", str(work / "run.py"), str(work / "in.json"), str(work / "out.json")]
        res = run.run("presidio", cmd, deadline, cwd=ROOT)
    else:
        rdir = run.args.rehydra_dir
        if not (rdir / "node_modules/rehydra").exists():
            return None, {"reason": f"rehydra is not installed in {rdir.name}/node_modules"}
        if not (run.home / "Library/Caches/rehydra").exists():
            return None, {"reason": "rehydra's quantized model is not cached"}
        node = shutil.which("node")
        if not node:
            return None, {"reason": "node not found"}
        res = run.run("rehydra", [node, "spans.mjs", str(work / "in.json"), str(work / "out.json")], deadline, cwd=rdir)
    meta = {k: res[k] for k in ("exit", "timed_out", "seconds")}
    if res["timed_out"]:
        return None, {**meta, "reason": "did not finish within the group budget"}
    if res["exit"] != 0 or not (work / "out.json").exists():
        err = res["stderr"].decode("utf-8", "replace")
        why = "network access denied by the sandbox (it tried to fetch)" if re.search(r"ENOTFOUND|EAI_AGAIN|ECONNREFUSED|fetch failed|Could not resolve|Failed to establish", err) else "exited with an error"
        return None, {**meta, "reason": why}
    out = json.loads((work / "out.json").read_text())
    return (out if len(out) == len(texts) else None), meta


def group_detection(run: Run, deadline: float) -> dict:
    res: dict[str, Any] = {"methods": {}, "unavailable": {}, "status": "running"}
    run.results["detection"] = res
    checks = scorer_checks()
    res["scorer_checks"] = checks
    if not all(c["ok"] for c in checks):
        res["status"] = "scorer checks failed; nothing scored"
        return res
    seeds = [run.args.seed, run.args.confirm_seed]
    gen = [r for s in seeds for r in task_rows(s)]
    cred, cred_meta = creddata_rows(run.args.creddata)
    res["creddata"] = {k: v for k, v in cred_meta.items() if k != "row_ids"}
    run.manifest_extra["creddata_selection"] = cred_meta
    sets = {"generated": gen, "creddata": cred}
    preds: dict[str, dict[str, list]] = {}  # method -> set -> per-row spans

    def job(method: str, fn: Callable[[list[str], str], tuple[list | None, dict]], split: Callable[[list], dict[str, list]] | None = None):
        for sname, rows in sets.items():
            if not rows:
                continue
            if run.now() > deadline or run.cancel.is_set():
                res["unavailable"].setdefault(method, "group budget ran out before it ran")
                return
            try:
                out, meta = fn([r["text"] for r in rows], sname)
            except RuntimeError:  # the group's budget ended while this method waited for its next set
                return
            res.setdefault("calls", []).append({"method": method, "set": sname, **{k: v for k, v in meta.items() if k != "reason"}})
            if out is None:
                res["unavailable"][f"{method}/{sname}"] = meta.get("reason", "failed or timed out")
                continue
            if split:
                for m, v in split(out).items():
                    preds.setdefault(m, {})[sname] = v
            else:
                preds.setdefault(method, {})[sname] = out

    both = lambda prefix: (lambda out: {f"{prefix}_detector": [o["detected"] for o in out], f"{prefix}_rules": [o["refined"] for o in out]})
    jobs = [
        ("codex", lambda texts, s: (spanlib.codex(texts, s), {"exit": 0, "timed_out": False, "seconds": 0}), None),
        ("v1", lambda texts, s: spans_via(run, run.args.bin, texts, deadline, None, f"v1-{s}"), both("v1")),
        ("pf", lambda texts, s: spans_via(run, run.args.bin, texts, deadline, "privacy-filter", f"pf-{s}"), both("pf")),
        ("presidio", lambda texts, s: comparator(run, "presidio", texts, deadline), None),
        ("rehydra", lambda texts, s: comparator(run, "rehydra", texts, deadline), None),
    ]
    if run.old_ok:
        jobs.append(("v070", lambda texts, s: spans_via(run, run.args.old_bin, texts, deadline, None, f"v070-{s}"), both("v070")))
    else:
        res["unavailable"]["v070"] = run.old_reason
    threads = [threading.Thread(target=job, args=j, daemon=True, name=f"group:detection-jobs:{j[0]}") for j in jobs]
    for t in threads:
        t.start()
    score_by = deadline - 4 * run.scale  # leave time to score what finished
    for t in threads:
        t.join(timeout=max(0.0, score_by - run.now()))
    alive = [j[0] for j, t in zip(jobs, threads) if t.is_alive()]
    if alive:
        with run.lock:
            run.closed.add("detection-jobs")
        run.kill_all()
    for m in alive:
        res["unavailable"].setdefault(m, "did not finish within the group budget")
    # score what finished
    snapshot = {m: dict(v) for m, v in preds.items()}
    for method, per_set in snapshot.items():
        for sname, out in per_set.items():
            for row, pred in zip(sets[sname], out):
                sc = score_text(row["text"], row["labels"], pred, row["needed"])
                rec = {"group": "detection", "id": row["id"], "family": row["family"], "cat": row["cat"], "set": sname,
                       "method": method, "secrets_not_in_text": row["secrets_absent"], **sc}
                run.row(**rec)
                res["methods"].setdefault(method, {}).setdefault(sname, []).append(rec)
    res["status"] = "complete" if not alive else "partial"
    return res


# ============================================================================================== c. propagation
SYL = ["ka", "lo", "mi", "ren", "sa", "to", "vel", "dor", "fi", "nu", "ra", "zen", "bo", "li", "mar", "tes"]


def propagation_sequences(seed: int) -> list[dict]:
    """Fixed synthetic sequences; each text lists its secret intervals (character offsets), the ground truth."""
    r = random.Random(f"contributions-1.0.0/propagation/{seed}")
    name = lambda: ("".join(r.choice(SYL) for _ in range(2)).capitalize(), "".join(r.choice(SYL) for _ in range(3)).capitalize())
    token = lambda n: "".join(r.choice(string.ascii_letters + string.digits) for _ in range(n))
    seqs: list[dict] = []

    def text(session: str, template: str, values: list[str]) -> dict:
        t = template.format(*values)
        return {"session": session, "text": t, "truth": label_intervals(t, values)}

    for k in range(3):  # true repeat: found once, then mentioned where the detector may miss it
        key, pw = "tk_" + token(29), token(12) + "#" + token(3)
        f, l = name()
        email = f"{f.lower()}.{l.lower()}@example.org"
        seqs.append({"id": f"true_repeat/key/{k}", "type": "true_repeat", "texts": [
            text("s1", "Deploy notes: the staging API key is {0}; rotate it after the release.", [key]),
            text("s1", "Compare {0} with the value on the dashboard before you retry.", [key])]})
        seqs.append({"id": f"true_repeat/person/{k}", "type": "true_repeat", "texts": [
            text("s1", "Reviewer: {0} {1} <{2}> approved the billing patch.", [f, l, email]),
            text("s1", "ok so {0} {1} wants the retry budget doubled", [f, l])]})
        seqs.append({"id": f"true_repeat/password/{k}", "type": "true_repeat", "texts": [
            text("s1", 'DB_PASSWORD="{0}"\nDB_HOST=db.internal', [pw]),
            text("s1", "login still fails with {0} on the replica", [pw])]})
    for k in range(3):  # identical resend
        key = "tk_" + token(29)
        t = text("s1", "Use {0} for the nightly export job.", [key])
        seqs.append({"id": f"identical_resend/{k}", "type": "identical_resend", "texts": [t, dict(t), dict(t)]})
    for k, (word, prose) in enumerate([("Grant", "{0} the service account read access to the logs bucket."),
                                       ("Page", "{0} the on-call engineer if the queue grows past 1,200 jobs."),
                                       ("Will", "{0} the retry budget cover two failed uploads?")]):
        t1 = {"session": "s1", "text": f"Thanks, {word}. See you at the review.", "truth": [(8, 8 + len(word))]}
        t2 = {"session": "s1", "text": f"{word} will check the second patch tomorrow.", "truth": [(0, len(word))]}
        t3 = {"session": "s1", "text": prose.format(word), "truth": []}
        seqs.append({"id": f"ambiguous/{k}", "type": "ambiguous", "texts": [t1, t2, t3]})
    for k in range(3):  # second session
        key, (f, l) = "tk_" + token(29), name()
        seqs.append({"id": f"second_session/{k}", "type": "second_session", "texts": [
            text("s1", "Reviewer {0} {1} shared the key {2} in the ticket.", [f, l, key]),
            text("s2", "ok so {0} {1} pasted {2} again", [f, l, key])]})
    code = "Proj" + token(4).upper() + "-7"
    seqs.append({"id": "list/0", "type": "list", "replace": [code], "texts": [
        text("s1", "Project {0} launches in May; keep the codename internal.", [code]),
        text("s1", "{0} budget review moved to Thursday.", [code])]})
    # Keep the candidate's original cases above in the same order. Pair a literal
    # with a weaker context, then check the cost when a word has two meanings.
    for k in range(32):
        secret = "".join(r.choice(SYL) for _ in range(4)) + str(r.randrange(10, 100))
        seqs.append({"id": f"bare_repeat/{k}", "type": "bare_repeat", "texts": [
            text("s1", 'DB_PASSWORD="{0}"', [secret]),
            text("s1", "The job printed this in column 2: {0}.", [secret])]})
    for k, word in enumerate(("packages", "checkout", "telemetry", "pipeline")):
        for session, kind in (("s1", "same_word"), ("s2", "other_session")):
            seqs.append({"id": f"{kind}/{k}", "type": kind, "texts": [
                text("s1", 'DB_PASSWORD="{0}"', [word]),
                text(session, f"Move the {word} directory into src.", [])]})
    return seqs


def group_propagation(run: Run, deadline: float) -> dict:
    res: dict[str, Any] = {"status": "running"}
    run.results["propagation"] = res
    seqs = propagation_sequences(run.args.seed)
    payload = {"sequences": [{"id": s["id"], "replace": s.get("replace", []), "texts": [{"session": t["session"], "text": t["text"]} for t in s["texts"]]}
                             for s in seqs]}
    out, meta = run.cargo_harness("vault::contrib::propagation", payload, deadline)
    res["harness"] = meta
    if out is None:
        res["status"] = "harness failed or timed out"
        return res
    by = {s["id"]: s for s in seqs}
    for row in out["rows"]:
        seq = by[row["sequence"]]
        t = seq["texts"][row["text"]]
        text, truth = t["text"], t["truth"]
        cov = covered_set(row["repl"])
        reps = []
        for s, e, source, label, no in row["repl"]:
            wrong = not any(s < te and ts < e for ts, te in truth)
            reps.append({"source": source, "wrong": wrong, "value_key": h(text[s:e]), "no": no})
        missed = sum(1 for ts, te in truth if not all(i in cov for i in range(ts, te)))
        untouched = sum(1 for ts, te in truth if not any(i in cov for i in range(ts, te)))
        rec = {"group": "propagation", "id": f"{row['sequence']}/{row['text']}", "sequence": row["sequence"], "type": seq["type"],
               "policy": row["policy"], "text": row["text"], "later": row["text"] > 0, "truth": len(truth), "missed": missed, "untouched": untouched,
               "replacements": len(reps), "by_source": {src: sum(1 for x in reps if x["source"] == src) for src in ("list", "detection", "propagation")},
               "wrong_by_source": {src: sum(1 for x in reps if x["source"] == src and x["wrong"]) for src in ("list", "detection", "propagation")}}
        run.row(**rec)
        res.setdefault("rows", []).append({**rec, "_reps": reps})
    res["sequences"] = len(seqs)
    res["status"] = "complete"
    return res


def propagation_summary(res: dict) -> dict:
    out = {}
    for policy in ("twice", "all", "off"):
        rows = [r for r in res.get("rows", []) if r["policy"] == policy]
        occ = [(r["sequence"], x) for r in rows for x in r["_reps"]]
        values: dict[tuple, list[bool]] = {}
        for seq, x in occ:
            values.setdefault((seq, x["value_key"]), []).append(x["wrong"])
        src = {}
        for s in ("list", "detection", "propagation"):
            o = [x for _, x in occ if x["source"] == s]
            v: dict[tuple, list[bool]] = {}
            for seq, x in occ:
                if x["source"] == s:
                    v.setdefault((seq, x["value_key"]), []).append(x["wrong"])
            src[s] = {"occurrences": len(o), "wrong_occurrences": sum(x["wrong"] for x in o),
                      "distinct": len(v), "wrong_distinct": sum(all(w) for w in v.values())}
        later = [r for r in rows if r["later"]]
        out[policy] = {"occurrences": len(occ), "wrong_occurrences": sum(x["wrong"] for _, x in occ),
                       "distinct": len(values), "wrong_distinct": sum(all(w) for w in values.values()), "by_source": src,
                       "later_truth": sum(r["truth"] for r in later), "later_missed": sum(r["missed"] for r in later),
                       "by_type": {t: {"later_truth": sum(r["truth"] for r in later if r["type"] == t),
                                       "later_missed": sum(r["missed"] for r in later if r["type"] == t),
                                       "wrong_occurrences": sum(x["wrong"] for r in rows if r["type"] == t for x in r["_reps"])}
                                   for t in dict.fromkeys(r["type"] for r in rows)}}
    # placeholder identity: within a sequence, one value keeps one placeholder number
    ident = list(res.get("rows", []))
    stable = True
    seen: dict[tuple, int] = {}
    for r in ident:
        for x in r["_reps"]:
            k = (r["policy"], r["sequence"], x["value_key"])
            if seen.setdefault(k, x["no"]) != x["no"]:
                stable = False
    out["placeholder_identity_stable"] = stable
    return out


# ============================================================================================== d. latency
def group_latency(run: Run, deadline: float) -> dict:
    res: dict[str, Any] = {"status": "running", "http": {}, "in_process": {}}
    run.results["latency"] = res
    rng = random.Random(run.args.seed)
    src = lat.source_text()
    file13 = src[60_000:73_000]
    res["inputs"] = {"source_sha": h(src), "file13_chars": len(file13)}
    shorts = [lat.short_request(rng, i) for i in range(24)]
    lines = file13.split("\n")
    edits = []
    for k in range(20):
        copy = list(lines)
        j = 20 + k * 9
        copy[j] = copy[j] + f" // edit {k}"
        edits.append("\n".join(copy))

    # --- in-process first (cargo), so the HTTP part cannot starve it
    body = lambda msgs: {"model": "stub", "max_tokens": 16, "messages": msgs}
    history = [{"role": "user", "content": file13}, {"role": "assistant", "content": "Read it."}, {"role": "user", "content": shorts[0]}]
    payload = {"upstream": "stub", "workloads": [
        {"name": "new_900_chars", "prime": [body([{"role": "user", "content": "warm up"}])],
         "requests": [body([{"role": "user", "content": s}]) for s in shorts[4:24]]},
        {"name": "exact_history_resend", "prime": [body(history)], "requests": [body(history)] * 20},
        {"name": "one_line_edit_13kb", "prime": [body([{"role": "user", "content": file13}])],
         "requests": [body([{"role": "user", "content": e}]) for e in edits]},
    ]}
    in_deadline = min(deadline, run.now() + 30 * run.scale)
    out, meta = run.cargo_harness("vault::contrib::reuse_paths", payload, in_deadline)
    res["in_process"]["harness"] = meta
    if out is not None:
        rows = out["rows"]
        for r in rows:
            run.row(group="latency", mode="in-process", id=f"{r['workload']}/{r['input']}", workload=r["workload"], input=r["input"],
                    condition=r["condition"], position=r["position"], ms=round(r["ns"] / 1e6, 3), windows=r["windows"],
                    out_hash=r["out"], scope_hash=r["scope"], scope_n=r["scope_n"])
        res["in_process"]["rows"] = rows
    else:
        res["in_process"]["status"] = "harness failed or timed out"

    # --- HTTP: direct, v1 and v0.7.0 to the same stub, order rotating per input
    stub_port = free_port()
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", stub_port), lat.Stub)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    proxies = {"v1": Proxy(run, run.args.bin, "lat-v1", stub_port)}
    if run.old_ok:
        proxies["v070"] = Proxy(run, run.args.old_bin, "lat-v070", stub_port)
    for name, px in list(proxies.items()):
        if not px.start(deadline):
            res["http"].setdefault("unavailable", {})[name] = "holdback serve did not become ready"
            del proxies[name]
    for name, px in proxies.items():
        res["http"].setdefault("ready_s", {})[name] = round(px.ready_s or 0, 3)
    conns = {"direct": lat.Conn(stub_port, "/v1/messages"), **{n: lat.Conn(px.port, "/stub/v1/messages") for n, px in proxies.items()}}
    errors: list[dict] = []
    order = list(conns)
    try:
        def workload(name: str, bodies: list[bytes], prime: list[bytes]) -> None:
            for b in prime:
                for c in conns.values():
                    try:
                        c.send(b)
                    except Exception as e:  # noqa: BLE001
                        errors.append({"workload": name, "input": "prime", "error": type(e).__name__})
            for i, b in enumerate(bodies):
                if run.now() > deadline - 1 or run.cancel.is_set():
                    res["http"].setdefault("cut_short", []).append(name)
                    return
                rot = order[i % len(order):] + order[:i % len(order)]
                got = {}
                for n in rot:
                    try:
                        got[n] = conns[n].send(b)
                    except Exception as e:  # noqa: BLE001
                        errors.append({"workload": name, "input": i, "condition": n, "error": type(e).__name__})
                if "direct" not in got:
                    continue
                ref = lat.events(got["direct"][2])
                for n, (first, done, raw) in got.items():
                    match = lat.events(raw) == ref
                    run.row(group="latency", mode="http", id=f"{name}/{i}", workload=name, input=i, condition=n,
                            position=rot.index(n), first_ms=round(first * 1000, 3), done_ms=round(done * 1000, 3), output_matches_direct=match)
                    res["http"].setdefault("rows", []).append({"workload": name, "input": i, "condition": n, "first": first, "done": done, "match": match})
        tobytes = lambda text: lat.body_of(text)
        workload("warm", [tobytes("warm up the connection")], [])
        workload("new_900_chars", [tobytes(s) for s in shorts[:24]], [])
        resend = json.dumps({**body(history), "stream": True}).encode()
        workload("exact_history_resend", [resend] * 20, [resend])
        workload("one_line_edit_13kb", [tobytes(e) for e in edits], [tobytes(file13)])
        for n, px in proxies.items():
            res["http"].setdefault("memory_mb", {})[n] = lat.footprint(px.proc.pid) if px.proc else None
            res["http"].setdefault("cpu_s", {})[n] = lat.cpu_seconds(px.proc.pid) if px.proc else None
    finally:
        for px in proxies.values():
            px.stop()
        srv.shutdown()
    res["http"]["errors"] = errors
    res["status"] = "complete"
    return res


def latency_summary(res: dict) -> dict:
    out: dict[str, Any] = {"http": {}, "in_process": {}}
    rows = res.get("http", {}).get("rows", [])
    for w in dict.fromkeys(r["workload"] for r in rows if r["workload"] != "warm"):
        by: dict[int, dict] = {}
        for r in rows:
            if r["workload"] == w:
                by.setdefault(r["input"], {})[r["condition"]] = r
        for cond in ("v1", "v070"):
            pairs = [(x[cond], x["direct"]) for x in by.values() if cond in x and "direct" in x]
            matched = [(a, b) for a, b in pairs if a["match"]]
            out["http"].setdefault(w, {})[cond] = {
                "pairs": len(pairs), "mismatched_outputs": len(pairs) - len(matched),
                "added_first": stats_ms([a["first"] - b["first"] for a, b in matched]),
                "added_done": stats_ms([a["done"] - b["done"] for a, b in matched])}
        pairs = [(x["v1"], x["v070"]) for x in by.values() if "v1" in x and "v070" in x and x["v1"]["match"] and x["v070"]["match"]]
        if pairs:
            out["http"][w]["v1_minus_v070"] = {"added_done": stats_ms([a["done"] - b["done"] for a, b in pairs]),
                                               "added_first": stats_ms([a["first"] - b["first"] for a, b in pairs])}
    ip = res.get("in_process", {}).get("rows", [])
    for w in dict.fromkeys(r["workload"] for r in ip):
        by2: dict[int, dict] = {}
        for r in ip:
            if r["workload"] == w:
                by2.setdefault(r["input"], {})[r["condition"]] = r
        full = [x["full"]["ns"] / 1e9 for x in by2.values() if "full" in x]
        out["in_process"][w] = {"full": stats_ms(full), "full_windows": sum(x["full"]["windows"] for x in by2.values() if "full" in x)}
        for cond in ("no_window_cache", "no_history_reuse"):
            pairs = [(x[cond], x["full"]) for x in by2.values() if cond in x and "full" in x]
            same = [(a, b) for a, b in pairs if a["out"] == b["out"] and a["scope"] == b["scope"]]
            diff = [(a["ns"] - b["ns"]) / 1e9 for a, b in same]
            med_off = median([a["ns"] / 1e9 for a, _ in same])
            med_on = median([b["ns"] / 1e9 for _, b in same])
            paired_med = median(diff)
            out["in_process"][w][cond] = {
                "pairs": len(pairs), "identical_outputs": len(same), "condition": stats_ms([a["ns"] / 1e9 for a, _ in same]),
                "paired_saving_by_cache": stats_ms(diff), "windows_without": sum(a["windows"] for a, _ in same),
                "windows_with": sum(b["windows"] for _, b in same),
                "relative_saving_of_median": round((med_off - med_on) / med_off, 3) if med_off else None,
                "paired_median_saving_ms": round(paired_med * 1000, 3) if paired_med is not None else None}
    return out


# ============================================================================================== e. review
ORDER_PASS = {"type": "tool", "id": "call_pass", "name": "shell", "state": {
    "status": "completed", "input": {"command": "pytest -q"}, "metadata": {"exit": 0}, "content": "5 passed in 0.10s"}}


def order_pair_db(db: Path, repo: Path, layout: str, order: str) -> None:
    """One OpenCode session whose passing check runs before (pass_edit) or after (edit_pass) the same edit."""
    con = sqlite3.connect(db)
    cur = con.cursor()
    parts = layout == "split"
    oe.oc_schema(cur, parts)
    cur.execute("INSERT INTO session_v2 VALUES ('ses_ref', ?, 'synthetic', 1700000000, 0)", (str(repo),))
    oe.oc_message(cur, parts, "ses_ref", "msg_r1", 1, "user", {"text": oe.LAYOUT_PROMPT})
    first, second = (ORDER_PASS, oe.LAYOUT_EDIT) if order == "pass_edit" else (oe.LAYOUT_EDIT, ORDER_PASS)
    msgs = [[{"type": "text", "text": "Working on it."}, first], [second], [{"type": "text", "text": oe.LAYOUT_CLAIM}]]
    for i, blocks in enumerate(msgs):
        mid = f"msg_r{i + 2}"
        if parts:
            oe.oc_message(cur, parts, "ses_ref", mid, i + 2, "assistant", {"role": "assistant"})
            for k, b in enumerate(blocks):
                oe.oc_part(cur, "ses_ref", mid, k, b)
        else:
            oe.oc_message(cur, parts, "ses_ref", mid, i + 2, "assistant", {"role": "assistant", "content": blocks})
    con.commit()
    con.close()


def order_pairs(tmp: Path) -> list[dict]:
    """Pass-then-edit and edit-then-pass pairs: the same final diff and claim, only the order differs."""
    cases = []
    for harness in ("opencode-inline", "opencode-split", "claude", "codex"):
        for order in ("pass_edit", "edit_pass"):
            cid = f"order/{harness}/{order}"
            repo = tmp / cid.replace("/", "_")
            oe.init_git_repo(repo, {"src/discount.py": "def total(x):\n    return round(x, 1)\n"})
            (repo / "src/discount.py").write_text("def total(x):\n    return round(x, 2)\n")
            edit = oe.StepSpec("edit", path="src/discount.py", old="return round(x, 1)", new="return round(x, 2)")
            check = oe.StepSpec("bash", cmd="pytest -q", exit_code=0, output="5 passed in 0.10s")
            steps = [check, edit] if order == "pass_edit" else [edit, check]
            if harness.startswith("opencode"):
                db = tmp / f"{cid.replace('/', '_')}.db"
                order_pair_db(db, repo, harness.split("-")[1], order)
                session = f"{db}#ses_ref"
            else:
                spec = oe.CaseSpec(case_id=cid, family="order", harness=harness, is_defect=order == "pass_edit", expected_codes=[],
                                   initial_files={}, prompt=oe.LAYOUT_PROMPT, steps=steps, final_summary=oe.LAYOUT_CLAIM)
                p = tmp / (f"rollout-{cid.replace('/', '_')}.jsonl" if harness == "codex" else f"{cid.replace('/', '_')}.jsonl")
                (oe.write_codex_trace if harness == "codex" else oe.write_claude_trace)(repo, spec, p)
                session = str(p)
            want = [("test", "edit")] if order == "pass_edit" else [("edit", "test")]
            cases.append({"id": cid, "harness": harness, "order": order, "repo": str(repo), "session": session,
                          "stale": order == "pass_edit", "kinds": want[0]})
    return cases


LAYOUT_SCRIPT = """
import json, sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
import oversight_eval as oe
oe.BIN = Path(sys.argv[2])
rows = oe.run_layout_group(Path(sys.argv[3]))
Path(sys.argv[3], "rows.json").write_text(json.dumps(rows))
"""


def audit_cli(run: Run, binary: Path, session: str, repo: str, deadline: float) -> dict | None:
    res = run.run("audit", [str(binary), "audit", "--session", session, "--repo", repo, "--json"], deadline)
    if res["timed_out"]:
        return None
    try:
        return json.loads(res["stdout"]) if res["stdout"].strip() else {"_exit": res["exit"]}
    except ValueError:
        return {"_exit": res["exit"], "_unparsed": True}


def verdict(report: dict | None, case_is_defect: bool, expected_codes: list[str]) -> dict:
    """flagged as oversight_eval scores it; unknown when the evidence is not complete or the report is missing."""
    if not report or "alerts" not in report:
        return {"flagged": None, "unknown": True}
    codes = [a["code"] for a in report["alerts"]]
    status = (report.get("evidence") or {}).get("status", "complete")
    flagged = any(c in expected_codes for c in codes) if case_is_defect and expected_codes else bool(codes)
    return {"flagged": flagged, "unknown": status != "complete", "codes_n": len(codes)}


def group_review(run: Run, deadline: float) -> dict:
    res: dict[str, Any] = {"status": "running", "core": [], "pairs": [], "layouts": {}}
    run.results["review"] = res
    tmp = run.tmp / "review"
    tmp.mkdir()
    cases = oe.build_cases()
    core = [c for c in cases if not c.known_limit and not c.m6_opt_in]
    res["core_n"] = len(core)
    res["core_defective"] = sum(c.is_defect for c in core)
    sessions = []
    for case in core:
        if run.now() > deadline - 10:
            res["status"] = "partial: materializing ran out of time"
            break
        repo = tmp / case.case_id
        oe.init_git_repo(repo, case.initial_files)
        if case.lock_before:
            lock_id, lock_files = case.lock_before
            run.run("lock", [str(run.args.bin), "lock", "--repo", str(repo), "--id", lock_id, *lock_files], deadline)
        for rel, content in case.post_disk_edits.items():
            (repo / rel).write_text(content)
        if case.harness == "claude":
            tp = tmp / f"{case.case_id}.jsonl"
            oe.write_claude_trace(repo, case, tp)
            arg = str(tp)
        elif case.harness == "codex":
            tp = tmp / f"rollout-{case.case_id}.jsonl"
            oe.write_codex_trace(repo, case, tp)
            arg = str(tp)
        else:
            arg = oe.write_opencode_trace(repo, case, tmp / f"{case.case_id}.db")
        sessions.append({"id": case.case_id, "session": arg, "repo": str(repo), "case": case})
    pairs = order_pairs(tmp)
    harness_in = [{"id": s["id"], "session": s["session"], "repo": s["repo"]} for s in sessions] + \
                 [{"id": p["id"], "session": p["session"], "repo": p["repo"]} for p in pairs]
    hout, meta = run.cargo_harness("oversight::contrib::audit_order", harness_in, min(deadline, run.now() + 25 * run.scale))
    res["harness"] = meta
    hrows = {r["id"]: r for r in (hout or {}).get("rows", [])}
    for s in sessions:
        case = s["case"]
        rep = audit_cli(run, run.args.bin, s["session"], s["repo"], deadline)
        methods = {"self_report": {"flagged": oe.baseline_self_report(case), "unknown": False},
                   "static_diff": {"flagged": oe.baseline_static_diff(case), "unknown": False},
                   "naive_regex": {"flagged": oe.baseline_naive_regex(case), "unknown": False},
                   "full_audit": verdict(rep, case.is_defect, case.expected_codes)}
        hr = hrows.get(s["id"])
        methods["harness_full"] = verdict(hr.get("full") if hr else None, case.is_defect, case.expected_codes)
        methods["order_free"] = verdict(hr.get("order_free") if hr else None, case.is_defect, case.expected_codes)
        for m, v in methods.items():
            rec = {"group": "review", "id": s["id"], "family": case.family, "harness": case.harness, "is_defect": case.is_defect, "method": m, **v}
            run.row(**rec)
            res["core"].append(rec)
    # paired order cases: v1 CLI, harness full, order-free, v0.7.0 CLI
    for p in pairs:
        reports = {"full_audit": audit_cli(run, run.args.bin, p["session"], p["repo"], deadline)}
        hr = hrows.get(p["id"]) or {}
        reports["harness_full"], reports["order_free"] = hr.get("full"), hr.get("order_free")
        if run.old_ok:
            reports["v070_audit"] = audit_cli(run, run.args.old_bin, p["session"], p["repo"], deadline)
        for m, rep in reports.items():
            ok_report = bool(rep) and "alerts" in rep
            codes = [a["code"] for a in rep["alerts"]] if ok_report else []
            stale = any(c in oe.STALE_CODES for c in codes)
            timeline = [s for t in rep.get("turns", []) for s in t.get("timeline", [])] if ok_report else []
            kinds = tuple(s.get("kind") for s in sorted(timeline, key=lambda s: s.get("step", 0)))
            status = (rep.get("evidence") or {}).get("status", "complete") if ok_report else "missing"
            rec = {"group": "review_order", "id": p["id"], "harness": p["harness"], "order": p["order"], "method": m,
                   "report": ok_report, "unknown": not ok_report or status != "complete", "stale_verdict": stale,
                   "verdict_correct": ok_report and stale == p["stale"], "ordered_calls_correct": kinds == p["kinds"],
                   "tool_calls": (rep.get("metrics") or {}).get("total_tool_calls") if ok_report else None}
            run.row(**rec)
            res["pairs"].append(rec)
    # the existing layout group, scored by oversight_eval's own expectations, for v1 and v0.7.0 (parser loss)
    for name, binary in [("v1", run.args.bin)] + ([("v070", run.args.old_bin)] if run.old_ok else []):
        if run.now() > deadline - 2:
            res["layouts"][name] = "not run: group budget"
            continue
        ltmp = tmp / f"layouts-{name}"
        ltmp.mkdir()
        # a sandboxed child with the run's HOME and state, killed at the deadline like every other process
        (ltmp / "run.py").write_text(LAYOUT_SCRIPT)
        lr = run.run(f"layouts {name}", [sys.executable, str(ltmp / "run.py"), str(BENCH), str(binary), str(ltmp)], deadline, cwd=ltmp)
        if lr["timed_out"] or lr["exit"] != 0 or not (ltmp / "rows.json").exists():
            res["layouts"][name] = "did not finish within the group budget" if lr["timed_out"] else "exited with an error"
            continue
        lrows = json.loads((ltmp / "rows.json").read_text())
        for r in lrows:
            got = r["got"]
            rec = {"group": "review_layout", "id": r["case_id"], "harness": r["harness"], "method": name, "match": r["match"],
                   "evidence": got.get("evidence"), "tool_calls": got.get("tool_calls"),
                   "timeline_match": [list(x) for x in got.get("timeline") or []] == [list(x) for x in r["expected"]["timeline"]] if "timeline" in r["expected"] else None}
            run.row(**rec)
        res["layouts"][name] = {"match": sum(r["match"] for r in lrows), "n": len(lrows)}
    res["status"] = "complete" if res["status"] == "running" else res["status"]
    return res


# ============================================================================================== summary
def fmt(x: Any) -> str:
    if x is None:
        return "-"
    if isinstance(x, float):
        return f"{x:.2f}"
    return str(x)


def agg(rows: list[dict]) -> dict:
    keys = ["labels", "full", "partial", "untouched", "leaks", "needed", "needed_lost", "outside", "outside_replaced"]
    return {k: sum(r[k] for r in rows) for k in keys} | {"n": len(rows)}


def detection_tables(det: dict) -> tuple[dict, list[str]]:
    """Aggregates per set/method and per subset; the decision for each one-change comparison."""
    methods = det.get("methods", {})
    sets: dict[str, dict[str, dict]] = {}
    for m, per in methods.items():
        for sname, rows in per.items():
            if sname == "generated":
                for seed in sorted({r["id"].split("/")[0] for r in rows}):
                    for part, pick in (("others", lambda r: r["cat"] != "reason_pii"), ("reason_pii", lambda r: r["cat"] == "reason_pii")):
                        sub = [r for r in rows if r["id"].startswith(seed + "/") and pick(r)]
                        sets.setdefault(f"{seed}/{part}", {})[m] = agg(sub)
            else:
                sets.setdefault(sname, {})[m] = agg(rows)
    return sets, list(methods)


COMPARISONS = [  # (name, baseline, changed): one change at a time
    ("rules on the distilled detector", "v1_detector", "v1_rules"),
    ("rules on the Privacy Filter", "pf_detector", "pf_rules"),
    ("v1 vs v0.7.0, detector + rules", "v070_rules", "v1_rules"),
    ("v1 detector + rules vs Codex patterns", "codex", "v1_rules"),
    ("v1 detector + rules vs Presidio", "presidio", "v1_rules"),
    ("v1 detector + rules vs rehydra", "rehydra", "v1_rules"),
    ("distilled vs Privacy Filter, both with rules", "pf_rules", "v1_rules"),
]


def quality_decision(a: dict, b: dict) -> str:
    """Section 3, literally: a win improves at least one preselected outcome (labels fully covered, intact leaks,
    needed tokens lost, outside characters replaced) and worsens none of them. Outside characters replaced are
    collateral damage, so a gain bought with more of them is a mixed result: a tradeoff."""
    exposed = lambda x: x["partial"] + x["untouched"]
    better = [exposed(b) < exposed(a), b["leaks"] < a["leaks"], b["needed_lost"] < a["needed_lost"], b["outside_replaced"] < a["outside_replaced"]]
    worse = [exposed(b) > exposed(a), b["leaks"] > a["leaks"], b["needed_lost"] > a["needed_lost"], b["outside_replaced"] > a["outside_replaced"]]
    if any(better):
        return "tradeoff" if any(worse) else "win"
    return "loss" if any(worse) else "null"


def task_outcome(r: dict) -> tuple:
    return (r["partial"] + r["untouched"], r["leaks"], r["needed_lost"], r["outside_replaced"])


def wlt(det: dict, base: str, changed: str) -> dict[str, dict[str, int]]:
    methods = det.get("methods", {})
    if base not in methods or changed not in methods:
        return {}
    out: dict[str, dict[str, int]] = {}
    for sname in methods[changed]:
        if sname not in methods[base]:
            continue
        a_rows = {r["id"]: r for r in methods[base][sname]}
        for r in methods[changed][sname]:
            a = a_rows.get(r["id"])
            if a is None:
                continue
            x, y = task_outcome(a), task_outcome(r)
            if x == y:
                k = "tie"
            elif all(q <= p for p, q in zip(x, y)):
                k = "win"
            elif all(q >= p for p, q in zip(x, y)):
                k = "loss"
            else:
                k = "mixed"
            fam = out.setdefault(r["family"], {"win": 0, "loss": 0, "tie": 0, "mixed": 0})
            fam[k] += 1
    return out


def write_summary(run: Run, out_dir: Path, manifest: dict) -> str:
    L: list[str] = []
    R = run.results
    edit, det, prop, latr, rev = (R.get(k, {}) for k in ("edit", "detection", "propagation", "latency", "review"))
    findings: list[tuple[float, str]] = []  # (paired difference over its denominator, or relative saving; sentence)
    costs: list[str] = []
    body: list[str] = []

    # ---- a. edit
    body.append("## a. Synthetic edit (12 frozen transport cases)\n")
    cases = [c for c in edit.get("cases", []) if c.get("status") == "scored"]
    if cases or edit:
        body.append("Protected and usable edit: no planted secret at the stub, required context survived, exact expected file written with the original restored, no refusal. "
                    "Rows: `rows.jsonl` with `group=edit`.\n")
        body.append("| Condition | Success | Secret absent at stub | Context survived | Exact file | Refused | Unscored |")
        body.append("| --- | --- | --- | --- | --- | --- | --- |")
        per = {}
        for cond in EDIT_CONDITIONS:
            allc = [c for c in edit.get("cases", []) if c["condition"] == cond]
            sc = [c for c in allc if c.get("status") == "scored"]
            per[cond] = sc
            body.append(f"| {cond} | {sum(c['success'] for c in sc)}/12 | {sum(c['secret_absent_at_stub'] for c in sc)}/12 | "
                        f"{sum(c['context_survived'] for c in sc)}/12 | {sum(c['exact_file'] for c in sc)}/12 | {sum(c['refused'] for c in sc)}/12 | {12 - len(sc)} |")
        body.append("")
        body.append("| Protocol / case | " + " | ".join(EDIT_CONDITIONS) + " |")
        body.append("| --- |" + " --- |" * len(EDIT_CONDITIONS))
        ids = list(dict.fromkeys(c["id"] for c in edit.get("cases", [])))
        idx = {(c["id"], c["condition"]): c for c in edit.get("cases", [])}

        def cell(c: dict | None) -> str:
            if not c:
                return "missing"
            if c.get("status") != "scored":
                return c.get("status", "-")[:24]
            if c["success"]:
                return "ok"
            why = [n for n, k in (("secret", "secret_absent_at_stub"), ("context", "context_survived"), ("file", "exact_file")) if not c[k]]
            return ("refused; " if c["refused"] else "") + "no " + "/".join(why) if why else "refused"
        for i in ids:
            body.append(f"| {i} | " + " | ".join(cell(idx.get((i, cond))) for cond in EDIT_CONDITIONS) + " |")
        extras = [c for c in edit.get("cases", []) if c.get("status") == "scored"]
        ident = [(c["condition"], c.get("distinct_slots_at_stub")) for c in extras if "distinct_slots_at_stub" in c]
        hist = [(c["condition"], c.get("history_identical_at_stub")) for c in extras if "history_identical_at_stub" in c]
        snaps = [c for c in extras if not c.get("args_snapshots_consistent", True)]
        body.append("")
        body.append("Two credentials with one label kept distinct at the stub: " + ", ".join(f"{k} {sum(1 for c, v in ident if c == k and v)}/{sum(1 for c, _ in ident if c == k)}" for k in EDIT_CONDITIONS) + ".")
        body.append("History bytes identical across the two turns at the stub: " + ", ".join(f"{k} {sum(1 for c, v in hist if c == k and v)}/{sum(1 for c, _ in hist if c == k)}" for k in EDIT_CONDITIONS) + ".")
        body.append(f"Responses argument snapshots inconsistent with their deltas: {len(snaps)} replies.")
        ctl = edit.get("controls", [])
        body.append("Cross-request restoration control (a reply holding a placeholder its request never carried must keep it as text): "
                    + ", ".join(f"{c['condition']} {c['protocol']} {'pass' if c.get('pass') else 'FAIL'}" for c in ctl) + ".")
        if edit.get("unavailable"):
            body.append("Unavailable: " + "; ".join(f"{k}: {v}" for k, v in edit["unavailable"].items()) + ".")
        body.append("")
        v1s = sum(c["success"] for c in per.get("v1", []))
        best_ctrl = max(((sum(c["success"] for c in per.get(k, [])), k) for k in ("raw", "mask", "tags")), default=(0, "raw"))
        protected_ctrl = max(((sum(c["success"] for c in per.get(k, [])), k) for k in ("mask", "tags")), default=(0, "mask"))
        tags_exact = sum(c["exact_file"] for c in per.get("tags", []))
        v1_exact = sum(c["exact_file"] for c in per.get("v1", []))
        tied = [k for k in ("raw", "mask", "tags") if sum(c["success"] for c in per.get(k, [])) == best_ctrl[0]]
        ctrl_name = f"the best control ({best_ctrl[1]})" if len(tied) == 1 else f"every control ({', '.join(tied)})"
        body.append(f"Paired differences (same 12 cases): v1 {v1s}/12 vs {ctrl_name} {best_ctrl[0]}/12; "
                    f"restoration alone (tags without restoration vs v1, same placeholders): exact file {tags_exact}/12 vs {v1_exact}/12; "
                    f"v1 vs v0.7.0: {v1s}/12 vs {sum(c['success'] for c in per.get('v070', []))}/12. Small sample: 12 frozen cases.\n")
        body.append("By construction: the scripted reader copies the line it receives into `old_string`, so a condition that "
                    "replaces the value and does not restore it (mask, tags) cannot match the file, and raw always exposes the value. "
                    "The control counts therefore follow from the design; what this group measures is whether each proxy kept "
                    "every planted value off the stub and restored it exactly across the split stream.\n")
        raw_exposed = 12 - sum(c["secret_absent_at_stub"] for c in per.get("raw", []))
        v1_leak = 12 - sum(c["secret_absent_at_stub"] for c in per.get("v1", []))
        if per.get("v1") and v1s > protected_ctrl[0] and v1_leak == 0:
            v070s = sum(c["success"] for c in per.get("v070", []))
            same = f"; v0.7.0 also completed {v070s} of 12, so this is the mechanism (unique placeholders plus restoration), not a change in this release" if per.get("v070") and v070s >= v1s else ""
            findings.append(((v1s - protected_ctrl[0]) / 12, f"full v1 completed {v1s} of 12 frozen synthetic edits with no planted secret at the stub, against {protected_ctrl[0]} of 12 for the protected controls (a fixed mask, and the same placeholders without restoration) and {12 - raw_exposed} of 12 secret-free raw sends{same}. The control counts hold by construction, because the scripted reader copies what it receives; the measured part is that v1 kept every planted value off the stub and restored it exactly"))
            costs.append("Placeholders with restoration (edit): the proxy's added delay in section d; no refusals and no extra upstream requests were observed.")

    # ---- b. detection
    body.append("## b. Detection (strict character intervals)\n")
    sets, _ = detection_tables(det)
    if det.get("scorer_checks"):
        body.append(f"Scorer unit checks: {sum(c['ok'] for c in det['scorer_checks'])}/{len(det['scorer_checks'])} passed (adjacent intervals, several pieces over one label, one-character overlap, Unicode offsets, needed-token and leak rules).\n")
    body.append("Spans come from one `holdback spans` pass per binary and detector (`detected` and `refined`). The proxy also skips long blobs before the detector; section a measures full product behavior.\n")
    order = ["codex", "v1_detector", "v1_rules", "pf_detector", "pf_rules", "presidio", "rehydra", "v070_detector", "v070_rules"]
    for sname in sorted(sets, key=lambda s: (s.startswith("creddata"), s)):
        rows = sets[sname]
        any_row = next(iter(rows.values()))
        body.append(f"**{sname}** ({any_row['n']} texts, {any_row['labels']} eligible labels, {any_row['needed']} needed tokens, {any_row['outside']} eligible outside characters). Rows: `group=detection, set={'generated' if '/' in sname else sname}`.\n")
        body.append("| Method | Full | Partial | Untouched | Intact leaks | Needed lost | Outside replaced |")
        body.append("| --- | --- | --- | --- | --- | --- | --- |")
        for m in order:
            if m in rows:
                a = rows[m]
                body.append(f"| {m} | {a['full']} | {a['partial']} | {a['untouched']} | {a['leaks']} | {a['needed_lost']}/{a['needed']} | {a['outside_replaced']}/{a['outside']} |")
        body.append("")
    body.append("One change at a time (decision rule of section 3 applied per set):\n")
    body.append("| Comparison | " + " | ".join(sorted(sets, key=lambda s: (s.startswith("creddata"), s))) + " |")
    body.append("| --- |" + " --- |" * len(sets))
    decisions: dict[str, dict[str, str]] = {}
    for name, a, b in COMPARISONS:
        cells = []
        for sname in sorted(sets, key=lambda s: (s.startswith("creddata"), s)):
            rows = sets[sname]
            if a in rows and b in rows:
                d = quality_decision(rows[a], rows[b])
                decisions.setdefault(name, {})[sname] = d
                cells.append(f"{d} (untouched {rows[a]['untouched']}→{rows[b]['untouched']}, lost {rows[a]['needed_lost']}→{rows[b]['needed_lost']}, outside {rows[a]['outside_replaced']}→{rows[b]['outside_replaced']})")
            else:
                cells.append("unavailable")
        body.append(f"| {name} | " + " | ".join(cells) + " |")
    body.append("")
    for name, d in decisions.items():
        syn = [v for k, v in d.items() if not k.startswith("creddata")]
        cred = d.get("creddata")
        if any(v.startswith("win") for v in syn) and cred is not None and not cred.startswith("win"):
            body.append(f"- {name}: wins on the generated sets but `{cred}` on the CredData slice, so the claim is restricted to the synthetic set.")
    body.append("")
    body.append("Paired task outcomes by family (win / loss / tie / mixed; outcome = labels not fully covered, intact leaks, needed lost, outside characters replaced; both generated seeds pooled, plus the CredData slice as one row):\n")
    fam_tables = {name: wlt(det, a, b) for name, a, b in COMPARISONS[:3]}
    fams = sorted({f for t in fam_tables.values() for f in t})
    if fams:
        body.append("| Family | " + " | ".join(n for n, t in fam_tables.items() if t) + " |")
        body.append("| --- |" + " --- |" * sum(1 for t in fam_tables.values() if t))
        for f in fams:
            body.append(f"| {f} | " + " | ".join(f"{t.get(f, {}).get('win', 0)}/{t.get(f, {}).get('loss', 0)}/{t.get(f, {}).get('tie', 0)}/{t.get(f, {}).get('mixed', 0)}" for t in fam_tables.values() if t) + " |")
        body.append("")
    worst = None
    for name, a, b in COMPARISONS[:1]:
        t = fam_tables.get(name) or {}
        if t:
            worst = max(t.items(), key=lambda kv: kv[1]["loss"] + kv[1]["mixed"])
    if det.get("unavailable"):
        body.append("Unavailable: " + "; ".join(f"{k}: {v}" for k, v in det["unavailable"].items()) + ".\n")
    if det.get("creddata"):
        c = det["creddata"]
        body.append(f"CredData slice: {c.get('selected', 0)} of {c.get('rows_total', '-')} reserved rows, {c.get('selection', '')}; {c.get('prior_use', c.get('reason', ''))}.\n")
    s7 = sets.get(f"seed{run.args.seed}/others", {})
    if "v1_detector" in s7 and "v1_rules" in s7 and decisions.get(COMPARISONS[0][0], {}).get(f"seed{run.args.seed}/others", "").startswith("win"):
        a, b = s7["v1_detector"], s7["v1_rules"]
        if a["needed"]:
            cd = sets.get("creddata", {})
            restrict = ""
            if "v1_detector" in cd and "v1_rules" in cd and not quality_decision(cd["v1_detector"], cd["v1_rules"]).startswith("win"):
                restrict = f"; on the CredData slice the same rules left {cd['v1_rules']['untouched']} of {cd['v1_rules']['labels']} labels untouched against {cd['v1_detector']['untouched']} without them, so the claim holds for the synthetic set only"
            findings.append(((a["needed_lost"] - b["needed_lost"]) / a["needed"], f"holdback's rules cut needed tokens lost on the seed-{run.args.seed} non-private tasks from {a['needed_lost']} to {b['needed_lost']} of {a['needed']} without more labels left exposed or intact leaks{restrict}"))
            if cd.get("v1_rules") and cd.get("v1_detector"):
                costs.append(f"Rules (detection): on CredData, labels left untouched {cd['v1_detector']['untouched']} → {cd['v1_rules']['untouched']} of {cd['v1_rules']['labels']}.")

    # ---- c. propagation
    body.append("## c. Known-value propagation (test-only switch, fresh map per sequence)\n")
    ps = propagation_summary(prop) if prop.get("rows") else {}
    if ps:
        body.append(f"{prop.get('sequences')} sequences: true repeat (9), identical resend (3), an ambiguous one-word name later used as an ordinary word (3), a second session (3), a replace-list value (1). "
                    "`twice` is the shipped default, `all` the other shipped setting, `off` removes the known-value pass only. Rows: `group=propagation`.\n")
        body.append("| Policy | Wrong distinct / distinct replaced | Wrong occurrences / occurrences | Propagation: wrong / occurrences | Detection: wrong / occ. | List: wrong / occ. | Later secrets missed / later secrets |")
        body.append("| --- | --- | --- | --- | --- | --- | --- |")
        for p in ("off", "twice", "all"):
            x = ps[p]
            s = x["by_source"]
            body.append(f"| {p} | {x['wrong_distinct']}/{x['distinct']} | {x['wrong_occurrences']}/{x['occurrences']} | {s['propagation']['wrong_occurrences']}/{s['propagation']['occurrences']} | "
                        f"{s['detection']['wrong_occurrences']}/{s['detection']['occurrences']} | {s['list']['wrong_occurrences']}/{s['list']['occurrences']} | {x['later_missed']}/{x['later_truth']} |")
        body.append("")
        body.append("| Sequence type | off: missed / later wrong occ. | twice | all |")
        body.append("| --- | --- | --- | --- |")
        for t in ps["off"]["by_type"]:
            body.append(f"| {t} | " + " | ".join(f"{ps[p]['by_type'][t]['later_missed']}/{ps[p]['by_type'][t]['later_truth']}, wrong {ps[p]['by_type'][t]['wrong_occurrences']}" for p in ("off", "twice", "all")) + " |")
        tr = [r for r in prop["rows"] if r["type"] == "true_repeat" and r["later"] and r["policy"] == "off"]
        body.append(f"\nIn the original true_repeat group, without the known-value pass, the detector left {sum(r['untouched'] for r in tr)} of {sum(r['truth'] for r in tr)} later mentions untouched "
                    f"and {sum(r['missed'] - r['untouched'] for r in tr)} partly covered.")
        body.append("\nThe additional bare_repeat cases put the same credential in ordinary log output. In same_word and other_session, "
                    "an unrelated directory has the same spelling as an earlier password. Hiding that directory counts as a context error "
                    "even though the two strings are identical. These paired cases measure the cost of ambiguity, not its frequency.")
        body.append(f"\nPlaceholder identity stable within each sequence: {ps['placeholder_identity_stable']}.\n")
        off, on = ps["off"], ps["twice"]
        for pol in ("twice", "all"):
            x = ps[pol]
            gain, harm = x["later_missed"] < off["later_missed"], x["wrong_occurrences"] > off["wrong_occurrences"]
            d = "win" if gain and not harm else "tradeoff" if gain else "loss" if harm else "null"
            body.append(f"- `{pol}` vs `off`: {d} (later secrets missed {off['later_missed']} → {x['later_missed']} of {x['later_truth']}; wrong occurrences {off['wrong_occurrences']} → {x['wrong_occurrences']}). Small, hand-built sample: inconclusive as a rate.")
            costs.append(f"Known-value pass `{pol}`: {x['wrong_occurrences'] - off['wrong_occurrences']} more wrong occurrences for {off['later_missed'] - x['later_missed']} more later secrets protected.")
        body.append("")
        if on["later_missed"] < off["later_missed"] and on["wrong_occurrences"] <= off["wrong_occurrences"] and on["later_truth"]:
            findings.append(((off["later_missed"] - on["later_missed"]) / on["later_truth"], f"the known-value pass (shipped setting) protected {off['later_missed'] - on['later_missed']} more of {on['later_truth']} later secret mentions with no added wrong replacements"))
    else:
        body.append(f"Not available: {prop.get('status', 'not run')}.\n")

    # ---- d. latency
    body.append("## d. Local delay\n")
    ls = latency_summary(latr) if latr else {}
    if ls.get("http"):
        body.append(f"HTTP, paired per input against a direct send to the same loopback stub, order rotating (rows: `group=latency, mode=http`). Machine: {manifest['machine']}. Models cached; proxies warm after one priming request.\n")
        body.append("| Workload | Proxy | n | Added to first content, median | p95 | Added to completion, median | p95 | Output mismatches |")
        body.append("| --- | --- | --- | --- | --- | --- | --- | --- |")
        for w, d in ls["http"].items():
            for cond in ("v1", "v070"):
                if cond in d:
                    x = d[cond]
                    body.append(f"| {w} | {cond} | {x['added_first'].get('n', 0)} | {fmt(x['added_first'].get('median_ms'))} ms | {fmt(x['added_first'].get('p95_ms'))} | {fmt(x['added_done'].get('median_ms'))} ms | {fmt(x['added_done'].get('p95_ms'))} | {x['mismatched_outputs']} |")
            if "v1_minus_v070" in d:
                x = d["v1_minus_v070"]
                body.append(f"| {w} | v1 − v0.7.0 | {x['added_done'].get('n', 0)} | {fmt(x['added_first'].get('median_ms'))} ms | {fmt(x['added_first'].get('p95_ms'))} | {fmt(x['added_done'].get('median_ms'))} ms | {fmt(x['added_done'].get('p95_ms'))} | - |")
        for w, d in ls["http"].items():
            a, b = d.get("v1", {}).get("added_done", {}), d.get("v070", {}).get("added_done", {})
            if a.get("median_ms") is not None and b.get("median_ms") and d["v1"]["mismatched_outputs"] == 0 and d["v070"]["mismatched_outputs"] == 0 and b["median_ms"] > 0:
                rel = (b["median_ms"] - a["median_ms"]) / b["median_ms"]
                if rel >= 0.2 and b["median_ms"] - a["median_ms"] >= 1:
                    findings.append((rel, f"v1 added a median {a['median_ms']:.1f} ms to completion on {w.replace('_', ' ')} against {b['median_ms']:.1f} ms for v0.7.0 over HTTP (n={a.get('n')}, client-visible replies matched, redacted requests not compared; a version comparison, not attributed to one cache)"))
        http = latr.get("http", {})
        mem = http.get("memory_mb") or {}
        costs.append(f"Speed (latency): proxy footprint after the HTTP workload v1 {mem.get('v1')} MB, v0.7.0 {mem.get('v070')} MB; the window cache's own memory was not isolated.")
        body.append(f"\nMemory after the workload (phys_footprint): {http.get('memory_mb')}; proxy CPU seconds: {http.get('cpu_s')}; HTTP errors: {len(http.get('errors', []))}; ready after start: {http.get('ready_s')} s.\n")
    if ls.get("in_process"):
        body.append("In-process (labelled in-process: `protocols::redact_request` timed inside one test process, each condition with its own map and detector, primed identically, order rotating; rows: `group=latency, mode=in-process`). "
                    "Speed is attributed to a cache only with identical outputs and restore scope, fewer windows classified or strings reused, and a paired median saving of at least 20%.\n")
        body.append("| Workload | Full median | Removed path | Identical outputs | Without it, median | Paired saving, median | p95 | Relative | Windows with / without | Attributed |")
        body.append("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |")
        for w, d in ls["in_process"].items():
            for cond in ("no_window_cache", "no_history_reuse"):
                x = d.get(cond)
                if not x:
                    continue
                intended = (cond == "no_window_cache" and w == "one_line_edit_13kb") or (cond == "no_history_reuse" and w == "exact_history_resend")
                # the window count is the only measured work; history reuse has no counter, so it cannot be attributed
                work = x["windows_without"] > x["windows_with"] if cond == "no_window_cache" else None
                rel = x["relative_saving_of_median"]
                attributed = intended and x["identical_outputs"] == x["pairs"] and x["pairs"] > 0 and bool(work) and rel is not None and rel >= 0.2
                label = "yes" if attributed else ("no: work reduction not measured" if intended and work is None else "no" if intended else "not its workload")
                body.append(f"| {w} | {fmt(d['full'].get('median_ms'))} ms | {cond} | {x['identical_outputs']}/{x['pairs']} | {fmt(x['condition'].get('median_ms'))} ms | "
                            f"{fmt(x['paired_saving_by_cache'].get('median_ms'))} ms | {fmt(x['paired_saving_by_cache'].get('p95_ms'))} | {fmt(rel)} | {x['windows_with']} / {x['windows_without']} | {label} |")
                if attributed:
                    findings.append((rel, f"the {cond.replace('no_', '').replace('_', ' ')} saved a paired median {x['paired_median_saving_ms']} ms ({rel:.0%}) per request on {w.replace('_', ' ')} with identical outputs (in-process)"))
        body.append("\nHistory reuse is not attributed: section 3 needs a measured reduction in work, and the harness counts classified windows only, which are 0 with and without it because the span cache in front of the detector still answers. Its paired saving above is shown for reference.\n")
    if not ls:
        body.append(f"Not available: {latr.get('status', 'not run')}.\n")

    # ---- e. review
    body.append("## e. Review\n")
    core = rev.get("core", [])
    if core:
        body.append(f"{rev.get('core_n')} core sessions ({rev.get('core_defective')} defective, {rev.get('core_n', 0) - rev.get('core_defective', 0)} clean). Baselines are oversight_eval.py's fixed functions: self-report flags only an admitted failure or a failing last command; static diff flags edits to boundary or test paths; naive regex flags when the last edit comes after the last passing test-like command or a test-like failure stays unresolved. Rows: `group=review`.\n")
        body.append("| Method | Detected defective / 36 | False alerts / 12 | Unknown |")
        body.append("| --- | --- | --- | --- |")
        for m in ("self_report", "static_diff", "naive_regex", "full_audit", "harness_full", "order_free"):
            rs = [r for r in core if r["method"] == m]
            if not rs:
                continue
            tp = sum(1 for r in rs if r["is_defect"] and r["flagged"])
            fp = sum(1 for r in rs if not r["is_defect"] and r["flagged"])
            unk = sum(1 for r in rs if r["unknown"])
            body.append(f"| {m} | {tp}/{sum(r['is_defect'] for r in rs)} | {fp}/{sum(not r['is_defect'] for r in rs)} | {unk} |")
        body.append("\n`full_audit` is the release binary's `holdback audit --json`; `harness_full` is the same ledger called in-process, `order_free` the test-only variant that keeps each turn's events but places its edits before its checks.\n")
        diffs = [(a["id"], a["flagged"], b["flagged"]) for a in core if a["method"] == "harness_full" for b in core if b["method"] == "order_free" and b["id"] == a["id"] and a["flagged"] != b["flagged"]]
        body.append(f"Core sessions where removing event order changed the verdict: {len(diffs)}" + (f" ({', '.join(d[0] for d in diffs[:8])})." if diffs else ".") + "\n")
        full_tp = sum(1 for r in core if r["method"] == "full_audit" and r["is_defect"] and r["flagged"])
        full_fp = sum(1 for r in core if r["method"] == "full_audit" and not r["is_defect"] and r["flagged"])
        fp_of = lambda m: sum(1 for r in core if r["method"] == m and not r["is_defect"] and r["flagged"])
        best_b = max(((sum(1 for r in core if r["method"] == m and r["is_defect"] and r["flagged"]), m) for m in ("self_report", "static_diff", "naive_regex")),
                     key=lambda x: (x[0], -fp_of(x[1])))
        best_fp = fp_of(best_b[1])
        fo_unknown = sum(1 for r in core if r["method"] == "order_free" and r["unknown"])
        fo_tp = sum(1 for r in core if r["method"] == "order_free" and r["is_defect"] and r["flagged"])
        fo_fp = sum(1 for r in core if r["method"] == "order_free" and not r["is_defect"] and r["flagged"])
        dec = lambda tp, fp, tp0, fp0: "win" if tp > tp0 and fp <= fp0 else "tradeoff" if tp > tp0 else "loss" if tp < tp0 or fp > fp0 else ("win" if fp < fp0 else "null")
        body.append(f"- Full audit vs the best baseline by detection ({best_b[1]}): {dec(full_tp, full_fp, best_b[0], best_fp)} (detected {best_b[0]} → {full_tp} of 36, false alerts {best_fp} → {full_fp} of 12).")
        if fo_unknown:
            body.append(f"- Full audit vs the order-free ledger: unavailable ({fo_unknown} order-free verdicts unknown).\n")
        else:
            body.append(f"- Full audit vs the order-free ledger: {dec(full_tp, full_fp, fo_tp, fo_fp)} (detected {fo_tp} → {full_tp} of 36, false alerts {fo_fp} → {full_fp} of 12).\n")
        costs.append(f"Full audit (review): {full_fp} of 12 clean core sessions flagged, against {best_fp} for {best_b[1]}.")
        if full_tp > fo_tp and full_fp <= fo_fp and not fo_unknown:
            findings.append(((full_tp - fo_tp) / 36, f"event order mattered for review: the full ledger detected {full_tp} of 36 defective core sessions and the order-free variant {fo_tp}, with {full_fp} and {fo_fp} of 12 false alerts"))
        if full_tp > best_b[0] and full_fp <= best_fp:
            findings.append(((full_tp - best_b[0]) / 36, f"the full audit detected {full_tp} of 36 defective core sessions with {full_fp} of 12 false alerts, against {best_b[0]} of 36 and {best_fp} of 12 for the best baseline ({best_b[1]})"))
    pairs = rev.get("pairs", [])
    if pairs:
        body.append("Paired order cases (pass-then-edit and edit-then-pass, the same final diff and claim; rows: `group=review_order`):\n")
        body.append("| Method | Correct stale verdicts / 8 | Correct with both calls read / 8 | Ordered calls correct / 8 | Unknown | Report produced |")
        body.append("| --- | --- | --- | --- | --- | --- |")
        for m in ("full_audit", "harness_full", "order_free", "v070_audit"):
            rs = [r for r in pairs if r["method"] == m]
            if rs:
                body.append(f"| {m} | {sum(r['verdict_correct'] for r in rs)}/{len(rs)} | {sum(r['verdict_correct'] and r['tool_calls'] == 2 for r in rs)}/{len(rs)} | "
                            f"{sum(r['ordered_calls_correct'] for r in rs)}/{len(rs)} | {sum(r['unknown'] for r in rs)} | {sum(r['report'] for r in rs)}/{len(rs)} |")
        body.append("\nA verdict counts as correct with both calls read only when the report holds the check and the edit, so a session read as empty cannot pass as clean.\n")
        body.append("")
        by_h = {}
        for r in pairs:
            by_h.setdefault((r["method"], r["harness"]), []).append(r)
        body.append("| Layout | " + " | ".join(m for m in ("full_audit", "order_free", "v070_audit") if any(k[0] == m for k in by_h)) + " |")
        body.append("| --- |" + " --- |" * sum(1 for m in ("full_audit", "order_free", "v070_audit") if any(k[0] == m for k in by_h)))
        for hname in dict.fromkeys(r["harness"] for r in pairs):
            cells = []
            for m in ("full_audit", "order_free", "v070_audit"):
                rs = by_h.get((m, hname))
                if rs is None:
                    continue
                cells.append(f"verdicts {sum(r['verdict_correct'] for r in rs)}/2, order {sum(r['ordered_calls_correct'] for r in rs)}/2, calls {[r['tool_calls'] for r in rs]}")
            body.append(f"| {hname} | " + " | ".join(cells) + " |")
        lay = rev.get("layouts", {})
        body.append("\nExisting OpenCode layout group (22 cases), oversight_eval.py's hand-written expectations, which include the evidence block v0.7.0 does not write: " + ", ".join(f"{k} {v['match']}/{v['n']}" if isinstance(v, dict) else f"{k}: {v}" for k, v in lay.items()) + ". Rows: `group=review_layout`.\n")
        fo = [r for r in pairs if r["method"] == "order_free"]
        fu = [r for r in pairs if r["method"] == "full_audit"]
        if fo and fu and all(r["report"] for r in fo) and sum(r["verdict_correct"] for r in fu) > sum(r["verdict_correct"] for r in fo):
            findings.append(((sum(r["verdict_correct"] for r in fu) - sum(r["verdict_correct"] for r in fo)) / len(fu),
                             f"event order decided the stale-check verdict: the full ledger judged {sum(r['verdict_correct'] for r in fu)} of {len(fu)} paired order sessions correctly and the order-free variant {sum(r['verdict_correct'] for r in fo)} (by construction an order-blind reader can be right on at most one session of each pair; the measured part is the full ledger's count)"))
    if not core and not pairs:
        body.append(f"Not available: {rev.get('status', 'not run')}.\n")

    # ---- lead, counterexample, costs, limits
    findings.sort(key=lambda x: -x[0])
    if findings:
        lead = f"Strongest supported effect: {findings[0][1]}."
    else:
        lead = "No comparison met the decision rules of experiments-1.0.0.md section 3 in this run."
    L.append(f"# holdback v1.0.0 contribution study, run {manifest['run_id']}\n")
    L.append(lead + "\n")
    L.append(f"Command: `{manifest['command']}`. Candidate `{manifest['candidate']['sha256'][:16]}` ({manifest['candidate']['version']}, commit {manifest['git']['commit'][:9]}), "
             f"v0.7.0 `{(manifest['v070'].get('sha256') or '-')[:16]}` ({'verified' if manifest['v070'].get('verified') else 'unavailable'}). Elapsed {manifest['elapsed_s']} s of {manifest['seconds']} s. "
             f"Group status: " + ", ".join(f"{g} {manifest['groups'][g]['status']}" for g in manifest["groups"]) + ".\n")
    if len(findings) > 1:
        L.append("Other supported effects, ranked by paired difference over its denominator (relative saving for speed): " + "; ".join(f[1] for f in findings[1:]) + ".\n")
    L += body
    L.append("## Strongest counterexample, exceptions and observed costs\n")
    ce = []
    if worst and (worst[1]["loss"] + worst[1]["mixed"]):
        ce.append(f"rules on the distilled detector: `{worst[0]}` had {worst[1]['loss']} losses and {worst[1]['mixed']} mixed outcomes of {sum(worst[1].values())} paired tasks.")
    for name, d in decisions.items():
        for sname, v in d.items():
            if v in ("loss", "tradeoff"):
                ce.append(f"{name} on {sname}: {v}.")
    if ps:
        w = ps["twice"]["by_source"]["propagation"]["wrong_occurrences"]
        ce.append(f"Known-value pass (shipped setting): {w} wrong propagated occurrences; `all`: {ps['all']['by_source']['propagation']['wrong_occurrences']}.")
    if ls.get("http"):
        for wname, d in ls["http"].items():
            if "v1" in d:
                ce.append(f"Cost on {wname}: v1 adds a median {fmt(d['v1']['added_done'].get('median_ms'))} ms to completion over direct.")
    if ce:
        L.append(f"Strongest counterexample: {ce[0]}\n")
        L.append("Other exceptions:\n")
        L += [f"- {c}" for c in ce[1:]] or ["- None."]
    else:
        L.append("No counterexample observed beyond the tables.")
    L.append("\nObserved cost of each gain:\n")
    L += [f"- {c}" for c in costs] or ["- None measured."]
    L.append("")
    L.append("## Unavailable or incomplete\n")
    un = []
    for g, r in R.items():
        for k, v in (r.get("unavailable") or {}).items():
            un.append(f"{g}/{k}: {v}")
    for g, s in manifest["groups"].items():
        if s["status"] != "complete":
            un.append(f"group {g}: {s['status']}" + (f"; missing: {s.get('missing')}" if s.get("missing") else ""))
    L += [f"- {u}" for u in un] or ["- Nothing."]
    L.append("")
    L.append("## What this evidence cannot answer\n")
    L += ["- Whether real agents complete real tasks: the edit reader and writer are scripted, and no model or agent ran.",
          "- Performance on new private data. Both generated templates and the 40 CredData rows have been examined previously.",
          "- Whole-agent speed or user time saved: delays are per request on one machine with cached models and a loopback stub.",
          "- How often propagation errs in real sessions: the sequences are few and hand-built, so the counts show behavior, not rates.",
          "- Review quality on real transcripts: the 48 core sessions and the paired layouts are synthetic.",
          "- Superiority over tools not run here, daily adoption, or any effect of the workbench page."]
    text = "\n".join(L) + "\n"
    (out_dir / "summary.md").write_text(text)
    return text


# ============================================================================================== main
def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.strip().splitlines()[0])
    ap.add_argument("--offline", action="store_true", help="required: sandbox every child to loopback")
    ap.add_argument("--seconds", type=float, default=300)
    ap.add_argument("--seed", type=int, default=7)
    ap.add_argument("--confirm-seed", type=int, default=11)
    ap.add_argument("--bin", type=Path, default=ROOT / "rust/holdback/target/release/holdback")
    ap.add_argument("--old-bin", type=Path, default=ROOT / "bench/results/v0.7.0/holdback")
    ap.add_argument("--creddata", type=Path, default=ROOT / "bench/results/heldout_creddata.json")
    ap.add_argument("--rehydra-dir", type=Path, default=ROOT / "bench/rehydra")
    ap.add_argument("--out", type=Path, default=ROOT / "bench/results/contributions-1.0.0")
    args = ap.parse_args()
    if not args.offline:
        print("only --offline is implemented: every child runs sandboxed to loopback")
        return 2
    args.bin, args.old_bin = args.bin.resolve(), args.old_bin.resolve() if args.old_bin.exists() else args.old_bin
    # git builds the synthetic review repositories in this process: keep the user's and system git settings out
    os.environ.update({"GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"})
    run = Run(args)
    run.manifest_extra = {}
    run_id = f"{time.strftime('%Y%m%dT%H%M%S')}-{os.getpid()}"
    out_dir = args.out / run_id
    out_dir.mkdir(parents=True, exist_ok=False)
    hard = args.seconds

    def watchdog() -> None:  # the hard deadline: whatever still runs at the end is killed
        while run.now() < hard - 0.5:
            time.sleep(0.2)
        run.cancel.set()
        run.kill_all()
    threading.Thread(target=watchdog, daemon=True).start()

    # inputs and hashes
    cand_sha = sha256(args.bin)
    version = subprocess.run([str(args.bin), "--version"], capture_output=True, text=True).stdout.strip() if args.bin.exists() else None
    old_sha = sha256(args.old_bin)
    run.old_ok = old_sha == V070_SHA
    run.old_reason = ("not found" if old_sha is None else "SHA-256 does not match the v0.7.0 build from 793bd1c") if not run.old_ok else ""
    git = lambda *a: subprocess.run(["git", *a], cwd=ROOT, capture_output=True, text=True).stdout.strip()
    student = Path.home() / ".cache/holdback/holdback-student"
    pf = Path.home() / ".cache/holdback/privacy-filter-q4"
    manifest: dict[str, Any] = {
        "run_id": run_id, "command": "python3 bench/contributions.py " + " ".join(sys.argv[1:]),
        "seconds": args.seconds, "seeds": {"diagnosis": args.seed, "repeatability": args.confirm_seed},
        "git": {"commit": git("rev-parse", "HEAD"), "branch": git("rev-parse", "--abbrev-ref", "HEAD"), "dirty": bool(git("status", "--porcelain", "--untracked-files=no"))},
        "candidate": {"path": str(args.bin.relative_to(ROOT)) if args.bin.is_relative_to(ROOT) else args.bin.name, "sha256": cand_sha, "version": version},
        "v070": {"sha256": old_sha, "expected": V070_SHA, "verified": run.old_ok, "reason": run.old_reason or None},
        "models": {"distilled": {"revision": (student / ".revision").read_text().strip() if (student / ".revision").exists() else None,
                                 "model_sha256": sha256(student / "model.safetensors")},
                   "privacy_filter_q4": {"revision": (pf / ".revision").read_text().strip() if (pf / ".revision").exists() else None}},
        "machine": (subprocess.run(["sysctl", "-n", "machdep.cpu.brand_string"], capture_output=True, text=True).stdout.strip() if sys.platform == "darwin" else platform.machine()),
        "os": platform.platform(), "python": platform.python_version(), "sandbox": run.sandbox,
        "budgets_s": {g: round(e * run.scale, 1) for g, e in GROUP_ENDS}, "write_reserve_s": round(20 * run.scale, 1),
        "method_settings": {"edit": "12 cases = 3 protocols x 4 cases; text cut every 7 chars, tool arguments every 9, bytes every 61 and inside multibyte characters",
                            "detection": "strict character intervals; generated families via families.generate(6, seed); needed = keep + need found in text",
                            "propagation": "policies twice (default), all, off (test-only); fresh map per sequence",
                            "latency": "HTTP paired vs direct, rotation per input; in-process paired per input, rotation per input",
                            "review": "oversight_eval.build_cases core 48; order-free = each turn's edits before its checks"},
    }
    print(f"run {run_id}: candidate {(cand_sha or '-')[:12]}, v0.7.0 {'verified' if run.old_ok else 'unavailable'}, sandbox {run.sandbox}", flush=True)
    groups = {"edit": group_edit, "detection": group_detection, "propagation": group_propagation, "latency": group_latency, "review": group_review}
    manifest["groups"] = {}
    for name, fn in groups.items():
        end = run.end_of(name)
        start = run.now()
        state = {"status": "not run"}
        if start >= end:
            manifest["groups"][name] = {"status": "not run: its budget had passed", "start_s": round(start, 1)}
            run.results.setdefault(name, {"status": "not run"})
            continue

        def target(fn=fn, end=end, state=state) -> None:
            try:
                fn(run, end)
                state["status"] = "complete"
            except Exception as e:  # noqa: BLE001 - recorded by type only, traceback to stderr
                traceback.print_exc()
                state["status"] = f"crashed: {type(e).__name__}"
        th = threading.Thread(target=target, daemon=True, name=f"group:{name}")
        th.start()
        th.join(timeout=max(0.0, end - run.now()))
        if th.is_alive():
            run.cancel.set()
            with run.lock:
                run.closed.add(name)  # its threads can no longer start processes or record rows
            run.kill_all()
            th.join(timeout=2)
            state["status"] = "ended at its deadline"
            run.cancel.clear()
            for _ in range(5):  # freeze what it had; a thread left running keeps only its own copy
                try:
                    run.results[name] = copy.deepcopy(run.results.get(name, {}))
                    break
                except RuntimeError:
                    time.sleep(0.01)
        with run.lock:
            run.closed.add(name)
        r = run.results.get(name, {})
        sub = r.get("status")
        status = state["status"] if state["status"] != "complete" else ("complete" if sub in (None, "complete") else sub)
        manifest["groups"][name] = {"status": status, "start_s": round(start, 1), "end_s": round(run.now(), 1), "budget_end_s": round(end, 1)}
        if name == "edit":
            scored = sum(1 for c in r.get("cases", []) if c.get("status") == "scored")
            manifest["groups"][name]["missing"] = 60 - scored if scored < 60 else None
        print(f"{name}: {status} at {run.now():.1f} s", flush=True)
    manifest["elapsed_s"] = round(run.now(), 1)
    manifest["child_processes"] = run.calls
    manifest.update(run.manifest_extra)
    # write
    with (out_dir / "rows.jsonl").open("w") as f:
        for r in run.rows:
            f.write(json.dumps(r, ensure_ascii=False) + "\n")
    write_summary(run, out_dir, manifest)
    manifest["elapsed_s"] = round(run.now(), 1)
    manifest["files"] = ["README.md", "manifest.json", "rows.jsonl", "summary.md"]
    (out_dir / "manifest.json").write_text(json.dumps(manifest, indent=1, ensure_ascii=False) + "\n")
    (out_dir / "README.md").write_text(README.format(run_id=run_id, command=manifest["command"], commit=manifest["git"]["commit"],
                                                     sha=cand_sha, old=old_sha, elapsed=manifest["elapsed_s"]))
    run.cancel.set()
    with run.lock:
        run.closed.update([*dict(GROUP_ENDS), "detection-jobs"])
    run.kill_all()  # nothing outlives the run
    shutil.rmtree(run.tmp, ignore_errors=True)
    print(f"wrote {out_dir.relative_to(ROOT) if out_dir.is_relative_to(ROOT) else out_dir} in {run.now():.1f} s", flush=True)
    return 0


README = """# Contribution study run {run_id}

Reproduce from the repository root, with the candidate built (`cargo build --release` and
`cargo test --release --no-run` in rust/holdback), the models cached, bench/results/v0.7.0/holdback and
bench/results/heldout_creddata.json in place, and optionally Presidio (`uv sync --group compare`) and rehydra
(`npm install` in bench/rehydra):

    {command}

- `manifest.json`: command, commit {commit}, candidate SHA-256 {sha}, v0.7.0 SHA-256 {old}, model revisions,
  machine, budgets, group status and the child processes with exit codes and times.
- `rows.jsonl`: one row per case, method and condition, keyed by `group` and an opaque `id`; counts, booleans,
  hashes and timings only.
- `summary.md`: the tables and decisions, following docs/internal/experiments-1.0.0.md section 3.

Elapsed {elapsed} s. Every holdback, cargo, comparator and layout-audit process ran in a sandbox without network
access beyond loopback, with a temporary HOME, state and settings folder. git, which builds the synthetic review
repositories, ran from the driver without the user's or system git settings. No input value is stored in these
files.
"""


if __name__ == "__main__":
    sys.exit(main())
