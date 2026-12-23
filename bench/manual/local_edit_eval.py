"""Generate edits with a cached MLX language model on four synthetic fixtures.

    python bench/manual/local_edit_eval.py --model /path/to/local/snapshot --runs 3

Use a separate environment with mlx-lm installed. All HTTP endpoints use loopback.
A fixed writer applies a single JSON edit in a temporary directory. No generated
code or command is executed. Only scores, counts, timings and digests are saved.

Raw sees the file. Mask receives the proxy's request with every numbered tag
collapsed to one mask. Tags and restored score the *same* generated tool call,
before and after the real proxy restores its arguments. A new proxy per run
varies the starting placeholder number. These are repeated measures on four
fixtures, not independent samples of coding tasks.
"""
from __future__ import annotations

import argparse
import http.server
import importlib.metadata
import json
import os
import tempfile
import threading
import time
from collections import Counter
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))  # the modules in bench/
import contributions as edits
from latency import Proxy

PATH = edits.PROTOCOLS["chat"]
LIMIT = 256
EDIT = ('Return one JSON object only with string fields "file_path", "old_string", "new_string". '
        'Use exactly the full affected line for old_string and the full edited line for new_string. '
        'Omit the trailing newline. Copy all other characters exactly. Do not use Markdown.')


def parse_edit(text: str) -> dict | None:
    try:
        call = json.loads(text)
    except ValueError:
        return None
    return call if isinstance(call, dict) else None


def load_model(path: Path):
    os.environ["HF_HUB_OFFLINE"] = "1"
    os.environ["TRANSFORMERS_OFFLINE"] = "1"
    from mlx_lm import load

    if not path.is_dir():
        raise ValueError("a cached local model directory is required")
    return load(str(path.resolve()))


def infer(model, tokenizer, messages: list[dict]) -> tuple[str, dict]:
    from mlx_lm import stream_generate
    from mlx_lm.sample_utils import make_sampler

    prompt = tokenizer.apply_chat_template(messages, tokenize=True, add_generation_prompt=True,
                                            enable_thinking=False)
    start = time.perf_counter()
    output = []
    for step in stream_generate(model, tokenizer, prompt=prompt,
                                sampler=make_sampler(temp=0.0), max_tokens=LIMIT):
        output.append(step.text)
    if not output:
        raise RuntimeError("local model returned an empty stream")
    return "".join(output), {
        "prompt_tokens": step.prompt_tokens,
        "output_tokens": step.generation_tokens,
        "inference_ms": round((time.perf_counter() - start) * 1000, 1),
        "hit_limit": step.finish_reason == "length",
    }


class Endpoint(http.server.BaseHTTPRequestHandler):
    """Run greedy inference from the exact messages that reached this endpoint."""

    def log_message(self, *args):
        pass

    def do_POST(self):
        if self.path != PATH:
            self.send_error(404)
            return
        server = self.server
        messages = json.loads(self.rfile.read(int(self.headers["Content-Length"])))["messages"]
        exposed = any(s in m["content"] for m in messages for s in server.case["secrets"])
        if server.mode == "mask":
            for message in messages:
                message["content"] = edits.PLACEHOLDER.sub(edits.MASK, message["content"])
        text = "\n".join(m["content"] for m in messages)
        answer, metrics = infer(server.model, server.tokenizer, messages)
        call = parse_edit(answer) if server.is_edit else None
        server.captures.append({
            "secret_exposed": exposed,
            "needed_visible": all(token in text for token in server.case["required"]),
            **metrics,
        })
        server.generated = call
        data = edits.reply_stream("chat", "" if call is not None else answer, call)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def score(root: Path, case: dict, call: dict | None) -> dict:
    path = root / case["path"]
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(case["content"], encoding="utf-8")
    applied = edits.writer(root, case, call)
    return {"valid_json": call is not None, "applied": applied,
            "exact": applied and path.read_text(encoding="utf-8") == case["expected"]}


def measure(server, proxy, root: Path, case: dict, mode: str, run: int) -> list[dict]:
    server.case, server.mode, server.captures = case, mode, []
    port, path = (server.server_port, PATH) if mode == "raw" else (proxy.port, "/stub" + PATH)
    turns = []

    def send(is_edit):
        server.is_edit = is_edit
        request = {"model": "local", "messages": turns, "stream": True, "max_tokens": LIMIT}
        status, reply = edits.post(port, path, request, timeout=120)
        if status != 200 or b"[DONE]" not in reply:
            raise RuntimeError(f"missing stream or HTTP failure on {case['id']} ({status})")
        text, calls, ok = edits.read_stream("chat", reply)
        if not ok or len(calls) > 1:
            raise RuntimeError("inconsistent tool call")
        return text, calls[0] if calls else None

    shown = f"{case['path']}:\n{case['content']}"
    start = time.perf_counter()
    if "first" in case:
        turns.append({"role": "user", "content": f"{case['first']} Answer with the port number only.\n{shown}"})
        reply, _ = send(False)
        turns.append({"role": "assistant", "content": reply})
    task = case["task"] + "\n" + EDIT
    turns.append({"role": "user", "content": task if turns else task + "\n" + shown})
    _, call = send(True)
    stats = {"run": run, "case": case["id"], "source": mode,
             "elapsed_ms": round((time.perf_counter() - start) * 1000, 1), "turns": server.captures}
    rows = [{**stats, "condition": mode, **score(root, case, call)}]
    if mode == "restored":
        rows.append({**stats, "condition": "tags", **score(root, case, server.generated)})
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--model", type=Path, required=True)
    parser.add_argument("--bin", type=Path, default=Path(edits.spanlib.BINARY))
    parser.add_argument("--runs", type=int, default=1)
    parser.add_argument("--out", type=Path, default=edits.BENCH / "results/local-edits.json")
    args = parser.parse_args()
    if args.runs < 1 or not args.model.is_dir() or not args.bin.is_file():
        parser.error("provide a local model directory, release binary and positive run count")
    student = Path(os.environ.get("HOLDBACK_STUDENT_DIR", Path.home() / ".cache/holdback/holdback-student"))
    if not all((student / name).is_file() for name in ("config.json", "model.safetensors", "tokenizer.json")):
        parser.error("the local distilled detector is missing")
    rows = []
    with http.server.HTTPServer(("127.0.0.1", 0), Endpoint) as server:
        server.model, server.tokenizer = load_model(args.model)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            for run in range(1, args.runs + 1):
                with tempfile.TemporaryDirectory(prefix="hb-mlx-") as tmp:
                    proxy = Proxy(str(args.bin.resolve()), server.server_port, Path(tmp))
                    proxy.env.update(HOLDBACK_DETECTOR="distilled", HOLDBACK_STUDENT_DIR=str(student.resolve()))
                    try:
                        proxy.start()
                        for i, case in enumerate(edits.edit_cases()):
                            modes = ["raw", "mask", "restored"]
                            start = (run + i - 1) % len(modes)
                            for mode in modes[start:] + modes[:start]:
                                rows.extend(measure(server, proxy, Path(tmp), case, mode, run))
                    finally:
                        proxy.stop()
        finally:
            server.shutdown()
            thread.join()
    meta = {"binary_sha256": edits.sha256(args.bin), "model_snapshot": args.model.name,
            "mlx_lm": importlib.metadata.version("mlx-lm"), "temperature": 0, "max_tokens": LIMIT}
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps({"meta": meta, "rows": rows}, indent=2) + "\n")
    for mode in ("raw", "mask", "tags", "restored"):
        results = [r for r in rows if r["condition"] == mode]
        count = Counter(k for row in results for k in ("valid_json", "applied", "exact") if row[k])
        leaks = sum(any(t["secret_exposed"] for t in row["turns"]) for row in results)
        useful = sum(all(t["needed_visible"] for t in row["turns"]) for row in results)
        print(f"{mode:9} n={len(results)} exact={count['exact']} applied={count['applied']} "
              f"JSON={count['valid_json']} exposed={leaks} context={useful}")
    if any(t["secret_exposed"] for r in rows if r["condition"] != "raw" for t in r["turns"]):
        raise SystemExit("planted secret reached the local upstream in a protected condition")


if __name__ == "__main__":
    main()
