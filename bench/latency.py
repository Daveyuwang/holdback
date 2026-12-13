"""The proxy's added latency on a successful path, paired against direct sends to the same loopback stub.

Each measured request goes once straight to a local stub upstream and once through `holdback serve` to the same
stub, in alternating order, and the script reports the per-pair difference. The stub answers every Anthropic
Messages request with the same short stream, so a refused or failed request never counts as fast: any non-200
answer or any reply that differs from the direct one is a failure. Inputs are synthetic and generated from a
fixed seed; the script prints only sizes, counts and timings.

Workloads follow docs/internal/implementation-1.0.0.md section 4: process start, new ~900-character requests,
exact resends, one-line edits in 13 KB, new 48,000-character sources, a 100 KB inline data URI, four concurrent clients,
memory and proxy CPU.

Usage: python3 bench/latency.py [--bin PATH] [--label NAME] [--seed 7]
Nothing leaves loopback. The proxy gets a temporary HOME, state and settings folders.
"""
from __future__ import annotations

import argparse
import hashlib
import http.client
import http.server
import json
import os
import random
import re
import shutil
import socket
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
DEFAULT_BIN = os.environ.get("HOLDBACK_BIN", str(REPO / "rust/holdback/target/release/holdback"))
DETECTOR_ENV = ("HOLDBACK_DETECTOR", "HOLDBACK_STUDENT_DIR", "HOLDBACK_MODEL_DIR")

REPLY = [
    {"type": "message_start", "message": {"id": "msg_stub", "type": "message", "role": "assistant", "model": "stub",
                                          "content": [], "stop_reason": None, "usage": {"input_tokens": 1, "output_tokens": 0}}},
    {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}},
    {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Done. The service restarted."}},
    {"type": "content_block_stop", "index": 0},
    {"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 6}},
    {"type": "message_stop"},
]
SSE = b"".join(f"event: {e['type']}\ndata: {json.dumps(e)}\n\n".encode() for e in REPLY)


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Stub(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    count = 0
    lock = threading.Lock()

    def do_POST(self):
        n = int(self.headers.get("content-length", 0))
        self.rfile.read(n)
        with Stub.lock:
            Stub.count += 1
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("content-length", str(len(SSE)))
        self.end_headers()
        try:
            self.wfile.write(SSE)
        except OSError:
            pass

    def log_message(self, *a):
        pass


# Synthetic inputs. Names are built from syllables so none belongs to a real person.
SYL = ["ka", "lo", "mi", "ren", "sa", "to", "vel", "dor", "fi", "nu", "ra", "zen", "bo", "li", "mar", "tes"]


def fake_name(rng: random.Random) -> str:
    first = "".join(rng.choice(SYL) for _ in range(2)).capitalize()
    last = "".join(rng.choice(SYL) for _ in range(3)).capitalize()
    return f"{first} {last}"


def short_request(rng: random.Random, i: int) -> str:
    name = fake_name(rng)
    user = name.split()[0].lower()
    head = (f"Please look at deploy.log. {name} ({user}@example.com) saw the error at 14:{i % 60:02d} on port "
            f"54{i % 100:02d} after commit {rng.getrandbits(28):07x}. ")
    filler = ["The service restarted twice and the queue grew to 1,200 jobs. ",
              "The worker pool drained after the retry budget ran out. ",
              "Latency on the read path doubled during the window. ",
              "The migration lock was held for longer than expected. "]
    body = head
    while len(body) < 880:
        body += rng.choice(filler)
    return body[:900]


def source_text() -> str:
    return "".join(f.read_text() for f in sorted((REPO / "rust/holdback/src").glob("*.rs")))


def body_of(text: str) -> bytes:
    return json.dumps({"model": "stub", "max_tokens": 16, "stream": True,
                       "messages": [{"role": "user", "content": text}]}).encode()


class Conn:
    """One persistent HTTP/1.1 connection, timing the first content event and the completed reply."""

    def __init__(self, port: int, path: str):
        self.port, self.path = port, path
        self.c = http.client.HTTPConnection("127.0.0.1", port, timeout=120)

    def send(self, body: bytes) -> tuple[float, float, bytes]:
        t0 = time.perf_counter()
        try:
            self.c.request("POST", self.path, body, {"content-type": "application/json", "x-api-key": "stub-key",
                                                     "anthropic-version": "2023-06-01"})
            r = self.c.getresponse()
        except (http.client.HTTPException, OSError):
            self.c.close()
            self.c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=120)
            raise
        first = None
        chunks = []
        while True:
            line = r.readline()
            if not line:
                break
            chunks.append(line)
            if first is None and b"content_block_delta" in line and line.startswith(b"data:"):
                first = time.perf_counter() - t0
        chunks.append(r.read())
        done = time.perf_counter() - t0
        if r.status != 200:
            raise RuntimeError(f"status {r.status}")
        return (first if first is not None else done), done, b"".join(chunks)


def events(raw: bytes) -> list:
    return [json.loads(l[5:]) for l in raw.split(b"\n") if l.startswith(b"data:")]


def footprint(pid: int) -> float | None:
    if sys.platform == "darwin":
        out = subprocess.run(["footprint", "-p", str(pid)], capture_output=True, text=True).stdout
        m = re.search(r"phys_footprint:\s*([\d.]+)\s*([KMG])B", out)
        if not m:
            return None
        return float(m.group(1)) * {"K": 1 / 1024, "M": 1, "G": 1024}[m.group(2)]
    m = re.search(r"VmRSS:\s*(\d+)", Path(f"/proc/{pid}/status").read_text())
    return int(m.group(1)) / 1024 if m else None


def cpu_seconds(pid: int) -> float | None:
    out = subprocess.run(["ps", "-o", "time=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()
    if not out:
        return None
    parts = [float(p) for p in out.replace("-", ":").split(":")]
    secs = 0.0
    for p in parts:
        secs = secs * 60 + p
    return secs


class Proxy:
    def __init__(self, binary: str, upstream_port: int, work: Path):
        self.binary, self.work = binary, work
        self.env = {k: v for k, v in os.environ.items()
                    if (k in DETECTOR_ENV or not k.startswith("HOLDBACK_"))
                    and k.lower() not in ("http_proxy", "https_proxy", "all_proxy", "no_proxy")
                    and not k.endswith("_API_KEY")}
        for d in ("home", "state", "config"):
            (work / d).mkdir(exist_ok=True)
        cache = Path.home() / ".cache/holdback"
        (work / "home/.cache").mkdir(parents=True, exist_ok=True)
        if not (work / "home/.cache/holdback").exists():
            (work / "home/.cache/holdback").symlink_to(cache)
        self.env |= {"HOME": str(work / "home"), "HOLDBACK_STATE_DIR": str(work / "state"),
                     "HOLDBACK_CONFIG_DIR": str(work / "config"),
                     "HOLDBACK_UPSTREAMS": f"stub=http://127.0.0.1:{upstream_port}"}
        self.proc = None
        self.port = None

    def start(self) -> float:
        self.stop()
        self.port = free_port()
        t0 = time.perf_counter()
        self.proc = subprocess.Popen([self.binary, "serve", "--port", str(self.port)], env=self.env,
                                     stdout=subprocess.DEVNULL, stderr=(self.work / "serve.log").open("w"))
        while self.proc.poll() is None:
            try:
                c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=1)
                c.request("GET", "/_holdback/status")
                r = c.getresponse()
                r.read()
                if r.status == 200:
                    return time.perf_counter() - t0
            except OSError:
                time.sleep(0.002)
        raise SystemExit(f"holdback serve exited with {self.proc.returncode}")

    def stop(self):
        if self.proc and self.proc.poll() is None:
            self.proc.kill()
            self.proc.wait()


def summary(xs: list[float]) -> dict:
    if not xs:
        return {"n": 0}
    s = sorted(xs)
    out = {"n": len(s), "median_ms": round(statistics.median(s) * 1000, 2)}
    if len(s) >= 20:
        out["p95_ms"] = round(s[min(len(s) - 1, int(round(0.95 * (len(s) - 1))))] * 1000, 2)
    out["max_ms"] = round(s[-1] * 1000, 2)
    return out


def paired(direct: Conn, proxied: Conn, bodies: list[bytes], failures: list) -> dict:
    """Alternate direct and proxied sends of each body; return per-pair added time to first content and to done."""
    first, done = [], []
    for i, b in enumerate(bodies):
        try:
            order = [(direct, "d"), (proxied, "p")] if i % 2 == 0 else [(proxied, "p"), (direct, "d")]
            got = {}
            for conn, tag in order:
                got[tag] = conn.send(b)
            if events(got["d"][2]) != events(got["p"][2]):
                failures.append({"input": i, "reason": "reply differs from direct"})
                continue
            first.append(got["p"][0] - got["d"][0])
            done.append(got["p"][1] - got["d"][1])
        except Exception as e:  # noqa: BLE001
            failures.append({"input": i, "reason": type(e).__name__ + ": " + str(e)[:80]})
    return {"added_first_content": summary(first), "added_done": summary(done)}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", default=DEFAULT_BIN)
    ap.add_argument("--label", default=None)
    ap.add_argument("--seed", type=int, default=7)
    ap.add_argument("--out", default=str(REPO / "bench/results/latency"))
    args = ap.parse_args()
    binary = str(Path(args.bin).resolve())
    version = subprocess.run([binary, "--version"], capture_output=True, text=True).stdout.strip()
    digest = hashlib.sha256(Path(binary).read_bytes()).hexdigest()
    label = args.label or version.replace(" ", "-")
    rng = random.Random(args.seed)
    t_all = time.perf_counter()

    stub_port = free_port()
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", stub_port), Stub)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    work = Path(tempfile.mkdtemp(prefix="hb-latency-"))
    px = Proxy(binary, stub_port, work)
    res = {"binary": binary, "version": version, "sha256": digest, "seed": args.seed,
           "machine": subprocess.run(["sysctl", "-n", "machdep.cpu.brand_string"], capture_output=True, text=True).stdout.strip()
           if sys.platform == "darwin" else os.uname().machine}
    failures: list = []
    try:
        # Fresh process: spawn to first ready status response, three launches; first inference separately.
        starts, firsts = [], []
        for k in range(3):
            starts.append(px.start())
            d, p = Conn(stub_port, "/v1/messages"), Conn(px.port, "/stub/v1/messages")
            b = body_of(short_request(random.Random(1000 + k), 1000 + k))
            t = p.send(b)
            firsts.append(t[1])
        res["start_to_ready"] = summary(starts)
        res["first_request_after_start_done"] = summary(firsts)
        time.sleep(0.5)
        res["memory_idle_mb"] = footprint(px.proc.pid)

        direct, proxied = Conn(stub_port, "/v1/messages"), Conn(px.port, "/stub/v1/messages")
        # Warm both connections with one throwaway pair.
        paired(direct, proxied, [body_of("warm up the connection")], [])

        new_short = [body_of(short_request(rng, i)) for i in range(40)]
        res["chars_short"] = len(json.loads(new_short[0])["messages"][0]["content"])
        res["new_900_chars"] = paired(direct, proxied, new_short, failures)

        resend = new_short[0]
        res["exact_resend"] = paired(direct, proxied, [resend] * 10, failures)

        src = source_text()
        file13 = src[60_000:73_000]
        paired(direct, proxied, [body_of(file13)], failures)
        lines = file13.split("\n")
        edits = []
        for k in range(5):
            j = 20 + k * 37
            copy = list(lines)
            copy[j] = copy[j] + f" // edit {k}"
            edits.append(body_of("\n".join(copy)))
        res["one_line_edit_13kb"] = paired(direct, proxied, edits, failures)

        big = [body_of(src[o:o + 48_000]) for o in (0, 50_000, 100_000)]
        res["new_48000_chars"] = paired(direct, proxied, big, failures)

        # A 100 KB inline base64 data URI beside an email; each copy differs so none is a resend.
        b64 = "data:image/png;base64," + "Ab3+Cd4/Ef5+Gh6/" * 6250
        mail = "ada.lovelace" + "@" + "example.org"
        uris = [body_of(f"{b64} sent by {mail}, copy {k}") for k in range(3)]
        res["data_uri_100kb"] = paired(direct, proxied, uris, failures)

        # Concurrency: the same fresh input set, once sequentially, then over four clients.
        conc_in = [body_of(short_request(random.Random(5000 + i), 5000 + i)) for i in range(32)]
        seq_set, par_set = conc_in[:16], conc_in[16:]
        c1 = Conn(px.port, "/stub/v1/messages")
        t0 = time.perf_counter()
        seq_lat = []
        for b in seq_set:
            try:
                seq_lat.append(c1.send(b)[1])
            except Exception as e:  # noqa: BLE001
                failures.append({"input": "seq", "reason": str(e)[:80]})
        seq_wall = time.perf_counter() - t0

        def worker(chunk):
            c = Conn(px.port, "/stub/v1/messages")
            out = []
            for b in chunk:
                try:
                    out.append(c.send(b)[1])
                except Exception as e:  # noqa: BLE001
                    failures.append({"input": "par", "reason": str(e)[:80]})
            return out

        t0 = time.perf_counter()
        with ThreadPoolExecutor(4) as ex:
            par_lat = [x for chunk in ex.map(worker, [par_set[i::4] for i in range(4)]) for x in chunk]
        par_wall = time.perf_counter() - t0
        res["concurrency"] = {
            "inputs_each": 16,
            "sequential_throughput_rps": round(len(seq_lat) / seq_wall, 2),
            "four_clients_throughput_rps": round(len(par_lat) / par_wall, 2),
            "speedup": round((len(par_lat) / par_wall) / (len(seq_lat) / seq_wall), 2) if seq_lat and par_lat else None,
            "slowest_four_clients_ms": round(max(par_lat) * 1000, 2) if par_lat else None,
        }
        res["memory_after_mb"] = footprint(px.proc.pid)
        res["proxy_cpu_seconds"] = cpu_seconds(px.proc.pid)
        res["stub_requests"] = Stub.count
    finally:
        px.stop()
        srv.shutdown()
        shutil.rmtree(work, ignore_errors=True)
    res["failures"] = failures
    res["wall_seconds"] = round(time.perf_counter() - t_all, 1)

    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    path = out / f"{label}-{time.strftime('%Y%m%d-%H%M%S')}.json"
    path.write_text(json.dumps(res, indent=1))

    def row(name, d):
        a, b = d["added_first_content"], d["added_done"]
        return f"{name:<24} n={a.get('n', 0):<3} first +{a.get('median_ms', '-')} ms (p95 {a.get('p95_ms', '-')})  done +{b.get('median_ms', '-')} ms"
    print(f"{version}  sha256 {digest[:12]}  {res['machine']}")
    print(f"start to ready           median {res['start_to_ready'].get('median_ms')} ms of 3; first request {res['first_request_after_start_done'].get('median_ms')} ms")
    for k in ("new_900_chars", "exact_resend", "one_line_edit_13kb", "new_48000_chars", "data_uri_100kb"):
        print(row(k, res[k]))
    c = res["concurrency"]
    print(f"four clients             {c['four_clients_throughput_rps']} rps vs {c['sequential_throughput_rps']} sequential ({c['speedup']}x), slowest {c['slowest_four_clients_ms']} ms")
    print(f"memory                   idle {res['memory_idle_mb']} MB, after {res['memory_after_mb']} MB; proxy CPU {res['proxy_cpu_seconds']} s")
    print(f"failures {len(failures)}; wall {res['wall_seconds']} s -> {path.relative_to(REPO) if path.is_relative_to(REPO) else path}")
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
