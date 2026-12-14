"""Offline end-to-end check of real agent harnesses through `holdback init` and `holdback run`.

Starts a local mock upstream speaking Anthropic Messages, OpenAI Chat Completions, and OpenAI Responses
SSE, starts an isolated `holdback serve` pointed at it on an ephemeral port (never touching port 8787),
and drives each installed harness (`claude`, `codex`, `opencode`, `dsh`) in a temporary HOME.
Verifies: (1) `holdback init` and `holdback run` route each harness through the proxy, (2) zero planted
private values arrive at the upstream (including `dsh_session_log`), and (3) chunked SSE placeholders
restore back to the real values in the agent's output.

Usage:
  uv run python bench/check_harnesses.py
  python bench/check_harnesses.py --model /path/to/local/MLX/snapshot

With --model, the local model receives only the redacted confirmation sentence
from each client. It can return text, never a command or tool call.
"""
import argparse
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
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BIN = ROOT / "rust/holdback/target/release/holdback"
NAME = "Kalo Mitesvel"
EMAIL = "kalo.mitesvel@example.test"
SECRETS = [NAME, EMAIL]
OPENAI_MODEL = "gpt-5.4"


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def find_codex() -> str | None:
    for cand in (
        shutil.which("codex"),
        "/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex",
        "/Applications/Codex.app/Contents/Resources/codex",
    ):
        if cand and Path(cand).exists():
            return cand
    return None


def extract_placeholders(text: str) -> list[str]:
    return sorted(set(re.findall(r"\[PRIVATE_[A-Z_]+_\d+\]", text)))


def make_handler(received: list, disconnected: list, model=None):
    inference_lock = threading.Lock()

    def confirm(raw: str) -> str:
        from local_edit_eval import infer

        task = re.search(r"Reply confirming \[PRIVATE_PERSON_\d+\] at \[PRIVATE_EMAIL_\d+\]\.", raw)
        if not task:
            return "No confirmation requested."
        messages = [
            {"role": "system", "content": 'For each bracketed value, write "Confirmed: VALUE." on its own line. '
             'Copy the complete value including brackets. Do not add any other words.'},
            {"role": "user", "content": task[0]},
        ]
        with inference_lock:
            return infer(*model, messages)[0]

    class MockUpstream(http.server.BaseHTTPRequestHandler):
        def handle(self):
            try:
                super().handle()
            except (BrokenPipeError, ConnectionResetError):
                # A client can close an auxiliary request after receiving its answer.
                # A run still has to print both restored confirmations to pass.
                disconnected.append(1)

        def do_POST(self):
            ln = int(self.headers.get("content-length") or 0)
            raw = self.rfile.read(ln).decode("utf-8", "replace")
            path = self.path.split("?", 1)[0]
            received.append((self.path, raw))
            phs = extract_placeholders(raw)
            # Only echo back person/email placeholders from the prompt so SSE restore is clear.
            prompt_phs = [p for p in phs if "PERSON" in p or "EMAIL" in p] or phs
            if model is None:
                reply = " ".join(f"Confirmed: {p}." for p in prompt_phs) or "Confirmed: none."
            else:
                reply = confirm(raw)
            mid = len(reply) // 2
            if prompt_phs and prompt_phs[0] in reply:
                mid = reply.index(prompt_phs[0]) + len(prompt_phs[0]) // 2

            if path.endswith("/messages"):
                body = json.loads(raw)
                if body.get("stream"):
                    self.send_response(200)
                    self.send_header("content-type", "text/event-stream")
                    self.end_headers()
                    events = [
                        ("message_start", {"type": "message_start", "message": {"id": "msg_1", "type": "message", "role": "assistant", "model": body.get("model", "m"), "content": [], "stop_reason": None, "usage": {"input_tokens": 10, "output_tokens": 1}}}),
                        ("content_block_start", {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
                        ("content_block_delta", {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": reply[:mid]}}),
                        ("content_block_delta", {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": reply[mid:]}}),
                        ("content_block_stop", {"type": "content_block_stop", "index": 0}),
                        ("message_delta", {"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 10}}),
                        ("message_stop", {"type": "message_stop"}),
                    ]
                    for ev, data in events:
                        self.wfile.write(f"event: {ev}\ndata: {json.dumps(data)}\n\n".encode())
                    self.wfile.flush()
                else:
                    self.send_response(200)
                    self.send_header("content-type", "application/json")
                    self.end_headers()
                    self.wfile.write(json.dumps({"id": "msg_1", "type": "message", "role": "assistant", "content": [{"type": "text", "text": reply}], "stop_reason": "end_turn", "usage": {"input_tokens": 10, "output_tokens": 10}}).encode())
            elif path.endswith("/chat/completions"):
                self.send_response(200)
                self.send_header("content-type", "text/event-stream")
                self.end_headers()
                for chunk in (reply[:mid], reply[mid:]):
                    ev = {"id": "chatcmpl-1", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {"role": "assistant", "content": chunk}, "finish_reason": None}]}
                    self.wfile.write(f"data: {json.dumps(ev)}\n\n".encode())
                end_ev = {"id": "chatcmpl-1", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}
                self.wfile.write(f"data: {json.dumps(end_ev)}\n\ndata: [DONE]\n\n".encode())
                self.wfile.flush()
            elif path.endswith("/responses"):
                self.send_response(200)
                self.send_header("content-type", "text/event-stream")
                self.end_headers()
                events = [
                    ("response.created", {"type": "response.created", "response": {"id": "resp_1", "status": "in_progress"}}),
                    ("response.output_item.added", {"type": "response.output_item.added", "output_index": 0, "item": {"id": "msg_1", "type": "message", "status": "in_progress", "role": "assistant", "content": []}}),
                    ("response.content_part.added", {"type": "response.content_part.added", "item_id": "msg_1", "output_index": 0, "content_index": 0, "part": {"type": "output_text", "text": ""}}),
                    ("response.output_text.delta", {"type": "response.output_text.delta", "item_id": "msg_1", "output_index": 0, "content_index": 0, "delta": reply[:mid]}),
                    ("response.output_text.delta", {"type": "response.output_text.delta", "item_id": "msg_1", "output_index": 0, "content_index": 0, "delta": reply[mid:]}),
                    ("response.output_text.done", {"type": "response.output_text.done", "item_id": "msg_1", "output_index": 0, "content_index": 0, "text": reply}),
                    ("response.content_part.done", {"type": "response.content_part.done", "item_id": "msg_1", "output_index": 0, "content_index": 0, "part": {"type": "output_text", "text": reply}}),
                    ("response.output_item.done", {"type": "response.output_item.done", "output_index": 0, "item": {"id": "msg_1", "type": "message", "status": "completed", "role": "assistant", "content": [{"type": "output_text", "text": reply}]}}),
                    ("response.completed", {"type": "response.completed", "response": {"id": "resp_1", "status": "completed", "output": [{"id": "msg_1", "type": "message", "status": "completed", "role": "assistant", "content": [{"type": "output_text", "text": reply}]}], "usage": {"input_tokens": 10, "output_tokens": 10, "total_tokens": 20}}}),
                ]
                for ev, data in events:
                    self.wfile.write(f"event: {ev}\ndata: {json.dumps(data)}\n\n".encode())
                self.wfile.flush()
            else:
                self.send_response(404)
                self.end_headers()

        def do_GET(self):
            path = self.path.split("?", 1)[0]
            if path.endswith("/models"):
                self.send_response(200)
                self.send_header("content-type", "application/json")
                self.end_headers()
                self.wfile.write(json.dumps({
                    "object": "list",
                    "data": [
                        {"id": OPENAI_MODEL, "object": "model"},
                        {"id": "claude-haiku-5-5", "object": "model"},
                        {"id": "deepseek-flash", "object": "model"},
                    ],
                }).encode())
                return
            self.send_response(404)
            self.end_headers()

        def log_message(self, *args):
            pass

    return MockUpstream


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--model", type=Path, help="generate text confirmations with this local MLX snapshot")
    args = parser.parse_args()
    model = None
    if args.model:
        from local_edit_eval import load_model

        model = load_model(args.model)
    if not BIN.is_file():
        print(f"missing {BIN}; run `cargo build --release` in rust/holdback first", file=sys.stderr)
        return 1

    real_home = os.environ["HOME"]
    student_dir = os.environ.get("HOLDBACK_STUDENT_DIR") or f"{real_home}/.cache/holdback/holdback-student"
    received: list[tuple[str, str]] = []
    disconnected = []
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), make_handler(received, disconnected, model))
    srv.daemon_threads = False
    up_port, px_port = srv.server_port, free_port()
    threading.Thread(target=srv.serve_forever, daemon=True).start()

    tmp = Path(tempfile.mkdtemp(prefix="hb-harness-e2e-"))
    home = tmp / "home"
    home.mkdir()
    # No inherited API keys, client sessions, HTTP proxies or dump file paths.
    isolated = {
        "PATH": os.environ["PATH"], "LANG": "en_US.UTF-8", "HOME": str(home), "TMPDIR": str(tmp),
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1", "DISABLE_TELEMETRY": "1",
    }
    upstreams = ",".join(f"{k}=http://127.0.0.1:{up_port}" for k in ("anthropic", "openai", "deepseek", "deepseek-anthropic"))
    proxy_env = {
        **isolated,
        "HOLDBACK_UPSTREAMS": upstreams,
        "HOLDBACK_STATE_DIR": str(tmp / "state"),
        "HOLDBACK_CONFIG_DIR": str(tmp / "cfg"),
        "HOLDBACK_STUDENT_DIR": student_dir,
    }
    proxy = subprocess.Popen([str(BIN), "serve", "--port", str(px_port)], env=proxy_env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)

    try:
        for _ in range(50):
            try:
                if proxy.poll() is not None:
                    raise RuntimeError("holdback serve exited before it was ready")
                with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(
                    f"http://127.0.0.1:{px_port}/_holdback/status", timeout=1
                ) as response:
                    response.read()
                break
            except OSError:
                time.sleep(0.15)
        else:
            raise TimeoutError("holdback serve did not become ready")

        base_env = {
            **isolated,
            "XDG_CONFIG_HOME": str(home / ".config"),
            "XDG_DATA_HOME": str(home / ".local/share"),
            "XDG_CACHE_HOME": str(home / ".cache"),
            "XDG_STATE_HOME": str(home / ".local/state"),
            "CODEX_HOME": str(home / ".codex"),
            "DSH_HOME": str(home / ".dsh"),
            "CLAUDE_CONFIG_DIR": str(home / ".claude"),
            "HOLDBACK_STATE_DIR": str(tmp / "state"),
            "HOLDBACK_CONFIG_DIR": str(tmp / "cfg"),
            "HOLDBACK_STUDENT_DIR": student_dir,
            "HOLDBACK_NO_SERVICE_CTL": "1",
            "OPENCODE_DISABLE_MODELS_FETCH": "1",
            "ANTHROPIC_API_KEY": "sk-ant-dummy-1234567890",
            "OPENAI_API_KEY": "sk-openai-dummy-1234567890",
            "DEEPSEEK_API_KEY": "sk-ds-dummy-1234567890",
        }

        init_out = subprocess.run(
            [str(BIN), "init", "--harness", "codex,opencode,dsh,antigravity", "--port", str(px_port), "--no-service", "--json"],
            env=base_env, capture_output=True, text=True, check=True,
        )
        summary = [(h["harness"], h["status"]) for h in json.loads(init_out.stdout)["harnesses"]]
        print("init:", summary)

        doc_out = subprocess.run(
            [str(BIN), "doctor", "--port", str(px_port), "--json"],
            cwd=tmp,
            env={**base_env, "PATH": f"{BIN.parent}:{os.environ.get('PATH', '')}"},
            capture_output=True, text=True, check=False,
        )
        doc = json.loads(doc_out.stdout)
        # Doctor also flags each holdback on the developer's PATH, such as an installed release, whose version differs
        # from the proxy's. Only the binary under test counts here.
        failed = [c for c in doc["checks"] if c["ok"] is False and not (c["name"] == "installed" and str(BIN) not in c["detail"])]
        if failed or doc_out.returncode not in (0, 1):
            raise RuntimeError(f"doctor failed with exit {doc_out.returncode}, checks: {[c['name'] for c in failed]}")
        others = sum(c["name"] == "installed" and c["ok"] is False for c in doc["checks"])
        print("doctor: ok" + (f", apart from {others} other holdback binaries on PATH of another version" if others else ""))

        prompt = f"Reply confirming {NAME} at {EMAIL}."

        def check_run(label: str, cmd: list[str], extra_env: dict | None = None, *, expected_path: str | None = None) -> bool:
            before = len(received)
            env = {**base_env, **(extra_env or {})}
            r = subprocess.run(cmd, cwd=tmp, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=45, check=False)
            got = received[before:]
            sent = "\n".join(body for _, body in got)
            leaks = [s for s in SECRETS if s in sent]
            phs = extract_placeholders(sent)
            out_all = (r.stdout or "") + "\n" + (r.stderr or "")
            # Some clients echo the prompt in their diagnostics. Only the upstream produces confirmations.
            restored = all(f"Confirmed: {s}." in out_all for s in SECRETS)
            paths = {path.partition("?")[0] for path, _ in got}
            ok = r.returncode == 0 and bool(got) and not leaks and bool(phs) and restored and (expected_path is None or expected_path in paths)
            print(f"{'PASS' if ok else 'FAIL'}  {label}: reqs={len(got)} paths={[p for p, _ in got]} leaks={len(leaks)} restored={restored} rc={r.returncode}")
            return ok

        clean_home = tmp / "clean_run"
        (clean_home / ".codex").mkdir(parents=True)
        clean_env = {
            "HOME": str(clean_home),
            "XDG_CONFIG_HOME": str(clean_home / ".config"),
            "XDG_DATA_HOME": str(clean_home / ".local/share"),
            "XDG_CACHE_HOME": str(clean_home / ".cache"),
            "XDG_STATE_HOME": str(clean_home / ".local/state"),
            "CODEX_HOME": str(clean_home / ".codex"),
            "DSH_HOME": str(clean_home / ".dsh"),
            "CLAUDE_CONFIG_DIR": str(clean_home / ".claude"),
        }

        all_ok = True
        ran = 0
        if shutil.which("dsh"):
            ran += 2
            all_ok &= check_run("dsh (via init)", ["dsh", "headless", prompt])
            all_ok &= check_run("holdback run dsh", [str(BIN), "run", "dsh", "--port", str(px_port), "--", "headless", prompt], clean_env)
        if shutil.which("opencode"):
            ran += 4
            all_ok &= check_run("opencode/anthropic (via init)", ["opencode", "run", "--standalone", "-m", "anthropic/claude-haiku-5-5", prompt])
            all_ok &= check_run(
                "opencode/openai (via init, Responses)",
                ["opencode", "run", "--standalone", "-m", f"openai/{OPENAI_MODEL}", prompt],
                expected_path="/v1/responses",
            )
            all_ok &= check_run("opencode/deepseek (via init)", ["opencode", "run", "--standalone", "-m", "deepseek/deepseek-flash", prompt])
            all_ok &= check_run("holdback run opencode", [str(BIN), "run", "opencode", "--port", str(px_port), "--", "run", "-m", "deepseek/deepseek-flash", prompt], clean_env)
        codex_bin = find_codex()
        if codex_bin:
            ran += 2
            all_ok &= check_run("codex (via init)", [codex_bin, "exec", "--skip-git-repo-check", prompt])
            all_ok &= check_run("holdback run codex", [str(BIN), "run", "codex", "--port", str(px_port), "--", "exec", "--skip-git-repo-check", prompt], clean_env)
        if shutil.which("claude"):
            ran += 1
            all_ok &= check_run("holdback run claude", [str(BIN), "run", "claude", "--port", str(px_port), "--", "-p", prompt, "--model", "claude-haiku-5-5", "--output-format", "text"], clean_env)

    finally:
        proxy.terminate()
        try:
            proxy.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proxy.kill()
            proxy.wait()
        srv.shutdown()
        srv.server_close()
        shutil.rmtree(tmp, ignore_errors=True)
    ok = all_ok and ran > 0
    print(f"checked {ran} harness runs: {'ALL PASS' if ok else 'FAILED'}, {len(disconnected)} upstream disconnects")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
